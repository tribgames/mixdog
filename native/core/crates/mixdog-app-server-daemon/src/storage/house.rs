//! What the page shows and does: the measurement behind it, its lists, and the one deletion that runs at a time.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::time::Duration;

use mixdog_app_protocol::v2::storage::StorageCleanFailure;
use mixdog_app_protocol::v2::storage::StorageCleanPreview;
use mixdog_app_protocol::v2::storage::StorageCleanRun;
use mixdog_app_protocol::v2::storage::StorageCleanStarted;
use mixdog_app_protocol::v2::storage::StorageCleanState;
use mixdog_app_protocol::v2::storage::StorageItem;
use mixdog_app_protocol::v2::storage::StorageItems;
use mixdog_app_protocol::v2::storage::StorageItemsQuery;
use mixdog_app_protocol::v2::storage::StorageKind;
use mixdog_app_protocol::v2::storage::StorageKindUsage;
use mixdog_app_protocol::v2::storage::StorageLoss;
use mixdog_app_protocol::v2::storage::StorageRefusal;
use mixdog_app_protocol::v2::storage::StorageSummary;
use mixdog_core_api::CoreError;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::invalid;
use mixdog_fsio::space::is_disk_full;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;
use mixdog_rt::time::wall_now_ms;
use mixdog_store::reserve::Reserve;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::Work;
use super::conversations::ConversationKeeper;
use super::conversations::Conversations;
use super::journal::Chosen;
use super::journal::Journal;
use super::journal::Line;
use super::journal::Loss;
use super::keepers::Around;
use super::keepers::Found;
use super::keepers::Keeper;
use super::keepers::Ours;
use super::keepers::Refused;
use super::keepers::Removal;
use super::on_lane;
use super::refs::Logs;
use super::refs::Refs;
use super::sizes;
use super::sizes::Due;
use super::sizes::Sizes;

pub const DOMAIN: &str = "storage";
/// Every kind, in the order the summary tells them.
pub const KINDS: [StorageKind; 7] = [
    StorageKind::Worktrees,
    StorageKind::Temporary,
    StorageKind::Conversations,
    StorageKind::AgentWork,
    StorageKind::Media,
    StorageKind::Attachments,
    StorageKind::Other,
];
/// How long a measurement is served before a look at the page asks for a new one.
const STALE: Duration = Duration::from_secs(10 * 60);
const PAGE: u32 = 100;
const PAGE_MAX: u32 = 500;
const IDS_MAX: usize = 5000;
const FAILURES_MAX: usize = 200;
/// The changes of one of these are told together.
const RUN_PAUSE: Duration = Duration::from_millis(200);
const SUMMARY_PAUSE: Duration = Duration::from_secs(1);
/// How often a start waits for the conversions of an update before it ends what an earlier one left.
const READY_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub enum News {
    Summary(StorageSummary),
    Clean(StorageCleanRun),
}

pub struct Parts {
    pub data: PathBuf,
    pub lane: MaintenanceIo,
    /// One for each kind.
    pub keepers: Vec<Arc<dyn Keeper>>,
    pub conversations: Arc<dyn Conversations>,
    pub announce: Arc<dyn Fn(News) + Send + Sync>,
    /// What everything here runs in: it ends with the app.
    pub work: Arc<Work>,
    /// Given to a deletion on a full disk, which frees more than it writes but writes first.
    pub reserve: Arc<Reserve>,
}

/// The last measurement, in its file as it is.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Measurement {
    version: u32,
    at: Option<i64>,
    found: BTreeMap<StorageKind, Vec<Found>>,
    sizes: Sizes,
}

const VERSION: u32 = 1;

#[derive(Default)]
struct State {
    measured: Arc<Measurement>,
    around: Around,
    /// Kinds some size of which is not known.
    pending: BTreeSet<StorageKind>,
    /// How often the above changed.
    changes: u64,
    /// Made of them off the runtime's threads ([`House::redraw`]).
    view: Arc<View>,
    /// The measurement under way.
    survey: Option<CancellationToken>,
    surveyed: Option<Instant>,
    run: Option<StorageCleanRun>,
    /// What the choice of the run left of its place.
    left: u32,
    cancel: CancellationToken,
    working: bool,
    /// Blobs of deleted conversations that are still to be taken back.
    owed: Vec<String>,
}

impl State {
    fn change(&mut self) -> &mut Measurement {
        self.changes += 1;
        Arc::make_mut(&mut self.measured)
    }
}

#[derive(Default)]
struct View {
    /// The [`State::changes`] it is made of.
    of: u64,
    /// Largest first, each with what its keeper finds it by.
    items: Vec<(StorageItem, String)>,
    /// Where in `items` each is, by which it is ([`which`]).
    by: HashMap<String, usize>,
    kinds: Vec<StorageKindUsage>,
    total: u64,
    safe_bytes: u64,
    safe_count: u32,
}

/// Where the kinds are in the data folder.
struct Places {
    data: PathBuf,
    /// In the order of the keepers.
    kinds: Vec<StorageKind>,
    roots: HashMap<&'static str, StorageKind>,
}

pub struct House {
    parts: Parts,
    folder: PathBuf,
    journal: Journal,
    places: Arc<Places>,
    state: Mutex<State>,
    /// What the logs name. A measurement or a deletion holds it from its first step to its last: one of them runs at a time.
    #[allow(clippy::disallowed_types, reason = "held across a whole measurement or deletion, which awaits lane jobs")]
    logs: tokio::sync::Mutex<Option<Logs>>,
    run_changed: Notify,
    summary_changed: Notify,
}

/// The hex digits of an id that tell what the item was like, and those that tell which it is.
const STAMP_DIGITS: usize = 12;
const SUBJECT_DIGITS: usize = 16;
/// Worktrees the question before a deletion has git look at together.
const LOOKS: usize = 4;

/// The id of an item: its keeper, what it was like when it was listed, and which it is. Short: 5000 of them fit one frame.
fn id_of(tag: &str, stamp: &str, subject: &str) -> String {
    format!("{tag}{}{}", hash_of(stamp, STAMP_DIGITS), hash_of(subject, SUBJECT_DIGITS))
}

fn hash_of(text: &str, digits: usize) -> String {
    sha2::Sha256::digest(text.as_bytes())[..digits / 2].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The parts of [`id_of`].
fn parsed(id: &str) -> Option<(&str, &str, &str)> {
    let (tag, hashes) = id.split_at_checked(1)?;
    let (stamp, subject) = hashes.split_at_checked(STAMP_DIGITS)?;
    (subject.len() == SUBJECT_DIGITS).then_some((tag, stamp, subject))
}

/// Which item `id` is of, however it was: one that changed since it was listed is still known by it.
fn which(id: &str) -> Option<String> {
    parsed(id).map(|(tag, _, subject)| format!("{tag}{subject}"))
}

pub fn add_failure(run: &mut StorageCleanRun, failure: Option<StorageCleanFailure>) {
    if let Some(failure) = failure {
        run.failed += 1;
        if run.failures.len() < FAILURES_MAX {
            run.failures.push(failure);
        }
    }
}

/// The ids of a choice, each once.
fn chosen(ids: &[String]) -> Result<HashSet<&str>, CoreError> {
    if ids.is_empty() || ids.len() > IDS_MAX {
        return Err(invalid("input.ids", "1 to 5000 ids"));
    }
    Ok(ids.iter().map(String::as_str).collect())
}

fn count(of: usize) -> u32 {
    u32::try_from(of).unwrap_or(u32::MAX)
}

impl Places {
    fn kind_of(&self, path: &Path) -> Option<StorageKind> {
        let below = path.strip_prefix(&self.data).ok()?;
        let first = below.components().next()?.as_os_str().to_str();
        Some(first.and_then(|name| self.roots.get(name)).copied().unwrap_or(StorageKind::Other))
    }

    /// Whether the files at `path` have one name each: those the app writes and shares with nobody.
    fn is_single(&self, path: &Path) -> bool {
        let single = [StorageKind::Conversations, StorageKind::Media, StorageKind::Attachments, StorageKind::AgentWork];
        self.kind_of(path).is_some_and(|kind| single.contains(&kind))
    }

    fn view(&self, measured: &Measurement, pending: &BTreeSet<StorageKind>, of: u64) -> View {
        let mut view = View { of, ..View::default() };
        let mut outside: HashMap<&Path, StorageKind> = HashMap::new();
        for kind in &self.kinds {
            for found in measured.found.get(kind).into_iter().flatten() {
                mixdog_rt::job_progress();
                let (mut bytes, mut known) = (found.beside, found.whole);
                for path in &found.paths {
                    let mut sizes = measured.sizes.below(path).peekable();
                    known &= sizes.peek().is_some();
                    bytes += sizes.map(|(_, size)| size.own).sum::<u64>();
                    if !path.starts_with(&self.data) {
                        outside.insert(path, *kind);
                    }
                }
                let item = StorageItem {
                    id: found.id.clone(),
                    subject: which(&found.id).unwrap_or_default(),
                    kind: *kind,
                    name: found.name.clone(),
                    detail: found.detail.clone(),
                    bytes,
                    measuring: !known && pending.contains(kind),
                    safe: found.safe && found.in_use.is_none(),
                    in_use: found.in_use,
                };
                view.items.push((item, found.subject.clone()));
            }
        }
        view.items.sort_by(|(a, _), (b, _)| b.bytes.cmp(&a.bytes).then_with(|| a.id.cmp(&b.id)));
        view.by = view.items.iter().enumerate().map(|(at, (item, _))| (item.subject.clone(), at)).collect();
        let mut totals: BTreeMap<StorageKind, u64> = BTreeMap::new();
        let mut counted = HashSet::new();
        for (path, size) in measured.sizes.iter() {
            let kind = self.kind_of(path).or_else(|| path.ancestors().find_map(|at| outside.get(at).copied())).unwrap_or(StorageKind::Other);
            let linked = size.linked.iter().filter(|(volume, number, _)| counted.insert((*volume, *number))).map(|(.., bytes)| bytes).sum::<u64>();
            *totals.entry(kind).or_default() += size.own + linked;
        }
        view.total = totals.values().sum();
        view.kinds = KINDS
            .into_iter()
            .map(|kind| StorageKindUsage {
                kind,
                bytes: totals.get(&kind).copied().unwrap_or_default(),
                measuring: pending.contains(&kind),
                cleanable: view.items.iter().any(|(item, _)| item.kind == kind && item.in_use.is_none()),
            })
            .collect();
        for (item, _) in view.items.iter().filter(|(item, _)| item.safe) {
            view.safe_bytes += item.bytes;
            view.safe_count += 1;
        }
        view
    }
}

impl House {
    /// The page's state as the last measurement and the last run left it.
    #[allow(clippy::disallowed_types, reason = "see House::logs")]
    pub async fn open(parts: Parts) -> Arc<Self> {
        let folder = parts.data.join("storage");
        let journal = Journal::new(&folder);
        let places = Arc::new(Places {
            data: parts.data.clone(),
            kinds: parts.keepers.iter().map(|keeper| keeper.kind()).collect(),
            roots: parts.keepers.iter().flat_map(|keeper| keeper.roots().iter().map(|root| (*root, keeper.kind()))).collect(),
        });
        let (file, record, at) = (folder.join("measured.json"), journal.clone(), places.clone());
        let read = on_lane(parts.lane, &parts.work.stop, move |lane| {
            let measured = mixdog_fsio::read(lane, &file).ok().and_then(|text| serde_json::from_slice::<Measurement>(&text).ok());
            let measured =
                measured.filter(|measured| measured.version == VERSION).unwrap_or_else(|| Measurement { version: VERSION, ..Measurement::default() });
            let pending: BTreeSet<StorageKind> = at.kinds.iter().copied().filter(|kind| !measured.found.contains_key(kind)).collect();
            let view = Arc::new(at.view(&measured, &pending, 0));
            (State { measured: Arc::new(measured), pending, view, ..State::default() }, record.read(lane))
        });
        let (mut state, told) = read.await.unwrap_or_default();
        if let Some(told) = &told {
            let mut run = told.run.clone();
            if !told.finished {
                run.state = StorageCleanState::Running;
            }
            state.run = Some(run);
            state.left = told.left;
            state.owed.clone_from(&told.blobs);
        }
        // No other deletion begins before what an earlier start left is ended.
        let told = told.filter(|told| !told.finished || !told.blobs.is_empty());
        state.working = told.is_some();
        let logs = tokio::sync::Mutex::new(None);
        let house =
            Arc::new(Self { folder, journal, places, state: Mutex::new(state), logs, run_changed: Notify::new(), summary_changed: Notify::new(), parts });
        let (runs, summaries, work) = (house.clone(), house.clone(), &house.parts.work);
        work.spawn("storage-run-news", async move {
            while runs.is_changed(&runs.run_changed).await {
                if let Some(run) = runs.last_run().map(|(_, run)| run) {
                    (runs.parts.announce)(News::Clean(run));
                }
                if runs.is_stopped(RUN_PAUSE).await {
                    return;
                }
            }
        });
        work.spawn("storage-summary-news", async move {
            while summaries.is_changed(&summaries.summary_changed).await {
                summaries.redraw().await;
                (summaries.parts.announce)(News::Summary(summaries.summary()));
                if summaries.is_stopped(SUMMARY_PAUSE).await {
                    return;
                }
            }
        });
        if let Some(told) = told {
            let house = house.clone();
            work.spawn("storage-recover", async move { house.recover(told).await });
        }
        house
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for news; `false` once the app ends.
    async fn is_changed(&self, changed: &Notify) -> bool {
        tokio::select! {
            biased;
            () = self.parts.work.stop.cancelled() => false,
            () = changed.notified() => true,
        }
    }

    /// Lets `pause` pass, or less when the app ends in it.
    async fn is_stopped(&self, pause: Duration) -> bool {
        mixdog_rt::time::timeout(pause, self.parts.work.stop.cancelled()).await.is_ok()
    }

    // ---- What is shown ----------------------------------------------------------------------------------------------------

    fn view(&self) -> Arc<View> {
        self.lock().view.clone()
    }

    /// Makes the view of what is known now. It takes in every item and size, so a lane does.
    async fn redraw(&self) {
        let (measured, pending, of) = {
            let state = self.lock();
            if state.view.of == state.changes {
                return;
            }
            (state.measured.clone(), state.pending.clone(), state.changes)
        };
        let places = self.places.clone();
        let Some(view) = on_lane(self.parts.lane, &self.parts.work.stop, move |_| places.view(&measured, &pending, of)).await else { return };
        let mut state = self.lock();
        if view.of > state.view.of {
            state.view = Arc::new(view);
        }
    }

    /// The last run, and what its choice left of its place.
    pub fn last_run(&self) -> Option<(u32, StorageCleanRun)> {
        let state = self.lock();
        state.run.clone().map(|run| (state.left, run))
    }

    pub fn summary(&self) -> StorageSummary {
        let view = self.view();
        let state = self.lock();
        StorageSummary {
            total_bytes: view.total,
            kinds: view.kinds.clone(),
            safe_bytes: view.safe_bytes,
            safe_count: view.safe_count,
            measuring: !state.pending.is_empty(),
            measured_at: state.measured.at,
            clean: state.run.clone(),
        }
    }

    pub async fn items(&self, query: &StorageItemsQuery) -> Result<StorageItems, CoreError> {
        let safe = query.safe == Some(true);
        if safe == query.kind.is_some() {
            return Err(invalid("query", "a kind, or safe: true"));
        }
        let after = match &query.cursor {
            Some(cursor) => {
                let parsed = cursor.split_once(' ').and_then(|(bytes, id)| Some((bytes.parse::<u64>().ok()?, id)));
                Some(parsed.ok_or_else(|| invalid("query.cursor", "nextCursor of the page before"))?)
            }
            None => None,
        };
        let view = self.view();
        let matching = || view.items.iter().filter(|(item, _)| if safe { item.safe } else { Some(item.kind) == query.kind });
        let mut rest = matching().filter(|(item, _)| after.is_none_or(|(bytes, id)| item.bytes < bytes || (item.bytes == bytes && item.id.as_str() > id)));
        let mut page: Vec<(StorageItem, String)> = rest.by_ref().take(query.limit.unwrap_or(PAGE).clamp(1, PAGE_MAX) as usize).cloned().collect();
        let next_cursor = rest.next().and(page.last()).map(|(last, _)| format!("{} {}", last.bytes, last.id));
        for (item, subject) in &mut page {
            if let Some(keeper) = parsed(&item.id).and_then(|(tag, ..)| self.keeper(tag)) {
                item.in_use = keeper.busy(subject, item.in_use).await;
                item.safe &= item.in_use.is_none();
            }
        }
        let measuring = {
            let state = self.lock();
            query.kind.map_or(!state.pending.is_empty(), |kind| state.pending.contains(&kind))
        };
        let (total, total_bytes) = (count(matching().count()), matching().map(|(item, _)| item.bytes).sum());
        Ok(StorageItems { items: page.into_iter().map(|(item, _)| item).collect(), next_cursor, total, total_bytes, measuring })
    }

    /// What the deletion of `ids` would come to.
    pub async fn preview(&self, ids: &[String]) -> Result<StorageCleanPreview, CoreError> {
        let chosen = chosen(ids)?;
        let (view, around) = (self.view(), self.lock().around.clone());
        let (mut preview, mut shown) = (StorageCleanPreview { count: 0, bytes: 0, conversations: None, losses: Vec::new() }, HashSet::new());
        for (item, subject) in view.items.iter().filter(|(item, _)| item.in_use.is_none() && chosen.contains(item.id.as_str())) {
            preview.count += 1;
            preview.bytes += item.bytes;
            if let Some(refs) = &around.refs {
                match item.kind {
                    StorageKind::Media => shown.extend(refs.asset_holders(subject)),
                    StorageKind::Attachments => shown.extend(refs.attachment_holders(subject)),
                    _ => {}
                }
            }
        }
        preview.conversations = around.refs.is_some().then(|| around.count(shown.into_iter()));
        let at_stake = |item: &StorageItem| item.detail.uncommitted.unwrap_or(0) > 0 || item.detail.unmerged.unwrap_or(0) > 0;
        let working: Vec<(&StorageItem, &str)> = view
            .items
            .iter()
            .filter(|(item, _)| item.in_use.is_none() && at_stake(item) && chosen.contains(item.id.as_str()))
            .map(|(item, subject)| (item, subject.as_str()))
            .collect();
        for some in working.chunks(LOOKS) {
            let looked = futures::future::join_all(some.iter().map(|(item, subject)| self.loss(&item.id, subject, &around))).await;
            preview.losses.extend(looked.into_iter().flatten());
        }
        Ok(preview)
    }

    /// What is lost with item `id`, for the question before it is deleted.
    async fn loss(&self, id: &str, subject: &str, around: &Around) -> Option<StorageLoss> {
        let (tag, hash, _) = parsed(id)?;
        let (stamp, loss) = self.keeper(tag)?.loss(subject, around, &self.parts.work.stop).await?;
        if hash_of(&stamp, STAMP_DIGITS) != hash {
            return None;
        }
        Some(StorageLoss { id: id.to_owned(), ..loss })
    }

    fn keeper(&self, tag: &str) -> Option<&Arc<dyn Keeper>> {
        self.parts.keepers.iter().find(|keeper| keeper.tag() == tag)
    }

    // ---- The measurement --------------------------------------------------------------------------------------------------

    /// Measures anew behind the caller, unless the last measurement is fresh or something is at work.
    pub fn refresh(self: &Arc<Self>) {
        let stop = self.parts.work.stop.child_token();
        {
            let mut state = self.lock();
            if state.working || state.survey.is_some() || state.surveyed.is_some_and(|at| at.elapsed() < STALE) {
                return;
            }
            state.survey = Some(stop.clone());
        }
        let house = self.clone();
        self.parts.work.spawn("storage-survey", async move {
            house.survey(&stop).await;
            {
                let mut state = house.lock();
                state.survey = None;
                if !stop.is_cancelled() {
                    state.surveyed = Some(Instant::now());
                }
            }
            house.summary_changed.notify_one();
        });
    }

    async fn survey(&self, stop: &CancellationToken) {
        let mut logs = self.logs.lock().await;
        self.load(&mut logs, stop).await;
        if !self.look_around(logs.as_ref(), stop).await {
            return;
        }
        for keeper in &self.parts.keepers {
            self.measure(keeper, stop).await;
        }
        let known = logs.is_some();
        if self.read_logs(&mut logs, None, stop).await.is_some_and(|changed| changed || !known) && self.look_around(logs.as_ref(), stop).await {
            for keeper in self.parts.keepers.iter().filter(|keeper| keeper.names_refs()) {
                self.measure(keeper, stop).await;
            }
        }
        if stop.is_cancelled() {
            return;
        }
        let measured = {
            let mut state = self.lock();
            state.change().at = Some(wall_now_ms());
            state.measured.clone()
        };
        let file = self.folder.join("measured.json");
        if let Some(Err(error)) = self.owned(stop, move |lane| super::write(lane, &file, &serde_json::to_vec(&*measured)?)).await {
            tracing::warn!(%error, "the measurement of the data folder was not kept");
        }
        self.redraw().await;
    }

    /// Runs `job`, which writes, unless another core owns the data folder.
    async fn owned(
        &self,
        cancel: &CancellationToken,
        job: impl FnOnce(&InLane<MaintenanceIo>) -> std::io::Result<()> + Send + 'static,
    ) -> Option<std::io::Result<()>> {
        let owner = self.parts.conversations.clone();
        on_lane(self.parts.lane, cancel, move |lane| owner.owns().then(|| job(lane))).await.flatten()
    }

    fn refs_file(&self) -> PathBuf {
        self.folder.join("refs.json")
    }

    async fn load(&self, logs: &mut Option<Logs>, stop: &CancellationToken) {
        if logs.is_none() {
            let file = self.refs_file();
            *logs = on_lane(self.parts.lane, stop, move |lane| Logs::load(lane, &file)).await.flatten();
        }
    }

    /// Reads the logs that changed, of the conversations `only` or else all; whether any did.
    async fn read_logs(&self, logs: &mut Option<Logs>, only: Option<Vec<String>>, stop: &CancellationToken) -> Option<bool> {
        let all = only.is_none();
        let read = logs.get_or_insert_default();
        let changed = read.refresh(self.parts.lane, &self.parts.data, only, stop).await?;
        if changed && all {
            let (file, read) = (self.refs_file(), read.clone());
            if let Some(Err(error)) = self.owned(stop, move |lane| read.save(lane, &file)).await {
                tracing::warn!(%error, "what the conversations name was not kept");
            }
        }
        Some(changed)
    }

    async fn together(&self, logs: Option<&Logs>, stop: &CancellationToken) -> Option<Arc<Refs>> {
        let logs = logs?.clone();
        on_lane(self.parts.lane, stop, move |_| Arc::new(logs.together())).await
    }

    /// Asks which conversations there are, with what `logs` tells of them; `false` when they cannot be told.
    async fn look_around(&self, logs: Option<&Logs>, stop: &CancellationToken) -> bool {
        let refs = self.together(logs, stop).await;
        let held = Arc::new(self.parts.conversations.held());
        match self.parts.conversations.sessions().await {
            Ok(sessions) => {
                let sessions = Arc::new(sessions.into_iter().map(|session| (session.id.clone(), session)).collect());
                self.lock().around = Around { sessions, held, refs };
                true
            }
            Err(why) => {
                tracing::warn!(why, "the conversations were not listed: the data folder is not measured");
                false
            }
        }
    }

    /// Lists what `keeper` holds and measures it.
    async fn measure(&self, keeper: &Arc<dyn Keeper>, stop: &CancellationToken) {
        let kind = keeper.kind();
        let around = self.lock().around.clone();
        let listed = keeper.list(&around, stop).await;
        if stop.is_cancelled() {
            return;
        }
        let (items, in_use): (HashSet<PathBuf>, HashSet<PathBuf>) = {
            let mut state = self.lock();
            match listed {
                Ok(mut found) => {
                    for one in &mut found {
                        one.id = id_of(keeper.tag(), &one.stamp, &one.subject);
                    }
                    state.change().found.insert(kind, found);
                }
                Err(why) => tracing::warn!(?kind, why, "what is stored was not listed"),
            }
            let found = state.change().found.entry(kind).or_default();
            let of = |running: bool| {
                found.iter().filter(move |found| !running || found.in_use == Some(StorageRefusal::Running)).flat_map(|found| found.paths.clone())
            };
            (of(false).collect(), of(true).collect())
        };
        let roots: Vec<PathBuf> = keeper.roots().iter().map(|root| self.parts.data.join(root)).collect();
        let Some(leaves) = on_lane(self.parts.lane, stop, move |lane| sizes::leaves(lane, &roots, &items)).await else { return };
        let due: Vec<Due> = {
            let mut state = self.lock();
            let kept: HashSet<&Path> = leaves.iter().map(PathBuf::as_path).collect();
            state.change().sizes.keep_only(|path| self.places.kind_of(path) == Some(kind), &kept);
            let known = |path: &PathBuf| state.measured.sizes.known(path);
            let due = leaves.iter().map(|path| Due { known: known(path), in_use: in_use.contains(path), ..self.due(path.clone()) });
            let due: Vec<Due> = due.collect();
            if due.iter().any(|due| due.known.is_none()) {
                state.pending.insert(kind);
            }
            due
        };
        self.summary_changed.notify_one();
        if self.measure_all(due, stop).await.is_none() {
            return;
        }
        {
            let mut state = self.lock();
            // Without what they name, no conversation's own blobs are known.
            if kind != StorageKind::Conversations || around.refs.is_some() {
                state.pending.remove(&kind);
            }
            state.changes += 1;
        }
        self.summary_changed.notify_one();
    }

    fn due(&self, path: PathBuf) -> Due {
        Due { known: None, in_use: false, single: self.places.is_single(&path), walk: None, path }
    }

    /// Measures `due`, a turn of the lane at a time: the bytes it takes less than was known. `None` when `stop` fired.
    async fn measure_all(&self, mut due: Vec<Due>, stop: &CancellationToken) -> Option<u64> {
        let mut less = 0;
        while !due.is_empty() {
            let halt = stop.clone();
            let turn = on_lane(self.parts.lane, stop, move |lane| (sizes::measure_some(lane, &mut due, mixdog_rt::wall_clock!(), &halt), due)).await;
            let (measured, left) = turn?;
            due = left;
            let measured = measured?;
            if !measured.is_empty() {
                less += self.lock().change().sizes.put(measured);
                self.summary_changed.notify_one();
            }
        }
        Some(less)
    }

    // ---- The deletion -----------------------------------------------------------------------------------------------------

    /// Starts the deletion of `ids` as run `id` and answers before the first goes. While one runs it is answered instead. An item is
    /// deleted with work in it only where `confirmed` names it, and with no more than it says.
    pub fn clean(
        self: &Arc<Self>,
        id: String,
        ids: Vec<String>,
        kind: Option<StorageKind>,
        confirmed: Vec<StorageLoss>,
    ) -> Result<StorageCleanStarted, CoreError> {
        let mut seen = chosen(&ids)?;
        let told = |loss: StorageLoss| {
            (loss.id, Loss { uncommitted: loss.uncommitted.unwrap_or(0).into(), unmerged: loss.unmerged.unwrap_or(0).into(), stamp: loss.stamp })
        };
        let agreed: HashMap<String, Loss> = confirmed.into_iter().map(told).collect();
        let of_place = |item: &StorageItem| kind.map_or(item.safe, |kind| item.kind == kind && item.in_use.is_none());
        if !self.parts.conversations.is_ready() {
            return Err(failed(DOMAIN, "The conversations are still being updated. Try again once that is done."));
        }
        if self.parts.work.stop.is_cancelled() {
            return Err(failed(DOMAIN, "Mixdog is closing."));
        }
        let view = self.view();
        let left = count(view.items.iter().filter(|(item, _)| of_place(item) && !seen.contains(item.id.as_str())).count());
        let items: Vec<Chosen> = ids
            .iter()
            .filter(|id| seen.remove(id.as_str()))
            .map(|id| {
                let item = which(id).and_then(|which| view.items.get(*view.by.get(&which)?));
                let kind = item.map(|(item, _)| item.kind).or_else(|| parsed(id).and_then(|(tag, ..)| self.keeper(tag)).map(|keeper| keeper.kind()));
                let name = item.map(|(item, _)| item.name.clone()).unwrap_or_default();
                let loss = agreed.get(id).cloned().unwrap_or_default();
                Chosen { id: id.clone(), subject: item.map(|(_, subject)| subject.clone()), kind, name, loss }
            })
            .collect();
        let run = StorageCleanRun {
            run_id: id,
            kind,
            seq: 1,
            state: StorageCleanState::Running,
            total: count(items.len()),
            done: 0,
            freed_bytes: 0,
            current: None,
            failed: 0,
            failures: Vec::new(),
            started_at: wall_now_ms(),
            finished_at: None,
        };
        let cancel = {
            let mut state = self.lock();
            if state.working
                && let Some(run) = &state.run
            {
                return Ok(StorageCleanStarted { started: false, run: run.clone(), left });
            }
            state.working = true;
            state.cancel = self.parts.work.stop.child_token();
            state.run = Some(run.clone());
            state.left = left;
            if let Some(survey) = &state.survey {
                survey.cancel();
            }
            state.cancel.clone()
        };
        self.run_changed.notify_one();
        let (house, told) = (self.clone(), run.clone());
        self.parts.work.spawn("storage-clean", async move { house.work(&told, items, left, &cancel).await });
        Ok(StorageCleanStarted { started: true, run, left })
    }

    /// Ends run `id` after the item at work; `false` when no such run is at work.
    pub fn cancel(&self, id: &str) -> bool {
        {
            let mut state = self.lock();
            if !state.working {
                return false;
            }
            let Some(run) = state.run.as_mut().filter(|run| run.run_id == id) else { return false };
            if run.state == StorageCleanState::Running {
                run.state = StorageCleanState::Stopping;
                run.seq += 1;
            }
            state.cancel.cancel();
        }
        self.run_changed.notify_one();
        true
    }

    fn update(&self, change: impl FnOnce(&mut StorageCleanRun)) {
        if let Some(run) = self.lock().run.as_mut() {
            change(run);
            run.seq += 1;
        }
        self.run_changed.notify_one();
    }

    async fn record(&self, line: Line) -> bool {
        let journal = self.journal.clone();
        // The record of what was done is written even while the app ends.
        let written = self.owned(&CancellationToken::new(), move |lane| journal.add(lane, &line)).await;
        match written {
            Some(Ok(())) => true,
            Some(Err(error)) => {
                tracing::warn!(%error, "the record of the deletion could not be written");
                false
            }
            None => false,
        }
    }

    async fn work(self: &Arc<Self>, run: &StorageCleanRun, items: Vec<Chosen>, left: u32, cancel: &CancellationToken) {
        let mut logs = self.logs.lock().await;
        let (journal, owed) = (self.journal.clone(), self.lock().owed.clone());
        let line = Line::Run { run: run.run_id.clone(), kind: run.kind, at: run.started_at, items: items.clone(), left };
        let reserve = self.parts.reserve.clone();
        let begin = move |lane: &InLane<MaintenanceIo>| {
            reserve.make_room(lane);
            match journal.start(lane, &line, owed.clone()) {
                Err(error) if is_disk_full(&error) && reserve.release() => journal.start(lane, &line, owed),
                started => started,
            }
        };
        let started = self.owned(&CancellationToken::new(), begin).await;
        let ended = if matches!(started, Some(Ok(()))) {
            self.each(&mut logs, &items, cancel).await
        } else {
            tracing::warn!(?started, "nothing is deleted: the record of it could not be written");
            StorageCleanState::Failed
        };
        drop(logs);
        self.finish(ended, true).await;
    }

    /// Reads what a deletion of `items` asks. What the logs name is known only as of now: without that, nothing it decides goes.
    async fn prepare(&self, logs: &mut Option<Logs>, mut items: impl Iterator<Item = &Chosen>, cancel: &CancellationToken) {
        let named = |item: &Chosen| self.parts.keepers.iter().any(|keeper| Some(keeper.kind()) == item.kind && keeper.names_refs());
        let mut read = false;
        if items.any(named) {
            self.load(logs, cancel).await;
            read = self.read_logs(logs, None, cancel).await.is_some();
        }
        if !self.look_around(logs.as_ref().filter(|_| read), cancel).await {
            self.lock().around.refs = None;
        }
    }

    async fn each(&self, logs: &mut Option<Logs>, items: &[Chosen], cancel: &CancellationToken) -> StorageCleanState {
        self.prepare(logs, items.iter(), cancel).await;
        for (at, item) in items.iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            self.update(|run| run.current = Some(item.name.clone()));
            if !self.one(logs, at, item).await {
                return StorageCleanState::Failed;
            }
        }
        if !self.collect().await {
            return StorageCleanState::Failed;
        }
        let done = self.lock().run.as_ref().is_some_and(|run| run.done == run.total);
        if done { StorageCleanState::Completed } else { StorageCleanState::Cancelled }
    }

    /// Deletes one chosen item; `false` when its record could not be written.
    async fn one(&self, logs: &mut Option<Logs>, at: usize, item: &Chosen) -> bool {
        let found = parsed(&item.id).and_then(|(tag, hash, _)| Some((self.keeper(tag)?, hash, item.subject.as_deref()?)));
        let (freed, refused) = match found {
            None => (0, Some(StorageRefusal::Changed.into())),
            Some((keeper, hash, subject)) => {
                let Some(told) = self.remove(logs, at, keeper, hash, subject, item.loss.clone()).await else { return false };
                told
            }
        };
        if refused.is_some() && self.parts.work.stop.is_cancelled() {
            // Begun, and cut short by the end of the app: the next start takes it up.
            return true;
        }
        let failure =
            refused.map(|Refused(reason, message)| StorageCleanFailure { id: item.id.clone(), kind: item.kind, name: item.name.clone(), reason, message });
        let recorded = self.record(Line::End { item: at, freed, failure: failure.clone() }).await;
        self.update(|run| {
            run.done += 1;
            run.freed_bytes += freed;
            run.current = None;
            add_failure(run, failure);
        });
        self.summary_changed.notify_one();
        recorded
    }

    /// The bytes that went, and why not all did; `None` when the intent could not be recorded, or another core owns the data
    /// folder by now: nothing was touched then.
    async fn remove(
        &self,
        logs: &mut Option<Logs>,
        at: usize,
        keeper: &Arc<dyn Keeper>,
        hash: &str,
        subject: &str,
        loss: Loss,
    ) -> Option<(u64, Option<Refused>)> {
        let kind = keeper.kind();
        if kind == StorageKind::Attachments {
            // A turn may have taken it up since the run began.
            let at_work = self.parts.conversations.at_work().await;
            let refs = match self.read_logs(logs, Some(at_work), &self.parts.work.stop).await {
                Some(false) => self.lock().around.refs.clone(),
                Some(true) => self.together(logs.as_ref(), &self.parts.work.stop).await,
                None => None,
            };
            self.lock().around.refs = refs;
        }
        let mut around = self.lock().around.clone();
        if matches!(kind, StorageKind::Conversations | StorageKind::AgentWork) {
            around.held = Arc::new(self.parts.conversations.held());
            match self.parts.conversations.sessions().await {
                Ok(sessions) => around.sessions = Arc::new(sessions.into_iter().map(|session| (session.id.clone(), session)).collect()),
                Err(message) => return Some((0, Some(Refused(StorageRefusal::Unknown, Some(message))))),
            }
        }
        let same = |stamp: &str| hash_of(stamp, STAMP_DIGITS) == hash;
        let found = {
            let state = self.lock();
            state.measured.found.get(&kind).and_then(|found| found.iter().find(|found| found.subject == subject && same(&found.stamp))).cloned()
        };
        let paths: Vec<PathBuf> = found.iter().flat_map(|found| found.paths.iter().chain(&found.along)).cloned().collect();
        let unknown: Vec<PathBuf> = {
            let state = self.lock();
            paths.iter().filter(|path| state.measured.sizes.below(path).next().is_none()).cloned().collect()
        };
        self.look_again(unknown).await;
        if kind == StorageKind::Conversations {
            let blobs = ConversationKeeper::blobs_of(&around, subject);
            if !blobs.is_empty() {
                if !self.record(Line::Blobs(blobs.clone())).await {
                    return None;
                }
                self.lock().owed.extend(blobs);
            }
        }
        if !self.record(Line::Begin(at)).await {
            return None;
        }
        // A cancel ends the run after this item: only the end of the app cuts it short.
        let owner = self.parts.conversations.clone();
        let ours: Ours = Arc::new(move || owner.owns());
        if !ours() {
            return None;
        }
        let removal = Removal { subject, same: &same, loss, around: &around, ours: &ours, cancel: &self.parts.work.stop };
        let refused = match self.way_to(&paths).await {
            Ok(()) => keeper.remove(&removal).await.err(),
            Err(refused) => Some(refused),
        };
        let touched =
            refused.as_ref().is_none_or(|Refused(reason, _)| matches!(reason, StorageRefusal::Locked | StorageRefusal::Refused | StorageRefusal::Unknown));
        let freed = if touched { self.look_again(paths).await } else { 0 };
        if refused.is_none()
            && let Some(found) = self.lock().change().found.get_mut(&kind)
        {
            found.retain(|found| found.subject != subject);
        }
        Some((freed, refused))
    }

    /// The last check of where those of `paths` lie that are in the data folder, from the root of their kind, which the person may
    /// keep elsewhere. What they are now, their owner asks itself again.
    async fn way_to(&self, paths: &[PathBuf]) -> Result<(), Refused> {
        let kinds = self.parts.keepers.iter().flat_map(|keeper| keeper.roots()).map(|root| self.parts.data.join(root));
        let (roots, paths): (Vec<PathBuf>, _) = (kinds.chain([self.parts.data.clone()]).collect(), paths.to_vec());
        let checked = on_lane(self.parts.lane, &self.parts.work.stop, move |lane| {
            let last = mixdog_statefile::Last { unused: true, unchanged: true, allowed: true };
            paths.iter().try_for_each(|path| {
                for root in &roots {
                    match mixdog_statefile::place_in(lane, root, path) {
                        Ok(Some(path)) => return mixdog_statefile::last_check(lane, root, &path, last),
                        Ok(None) => {}
                        Err(_) => return Err("where it lies cannot be told"),
                    }
                }
                Ok(())
            })
        });
        let why = checked.await.unwrap_or(Err("it could not be looked at"));
        why.map_err(|why| Refused(StorageRefusal::Unknown, Some(why.to_owned())))
    }

    /// Measures what is at `paths` now: the bytes it takes less than was known.
    async fn look_again(&self, paths: Vec<PathBuf>) -> u64 {
        let known: Vec<PathBuf> = {
            let state = self.lock();
            let below = |path: &PathBuf| state.measured.sizes.below(path).map(|(at, _)| at.clone()).collect::<Vec<_>>();
            paths.into_iter().flat_map(|path| Some(below(&path)).filter(|known| !known.is_empty()).unwrap_or_else(|| vec![path])).collect()
        };
        if known.is_empty() {
            return 0;
        }
        let due = known.into_iter().map(|path| self.due(path)).collect();
        self.measure_all(due, &self.parts.work.stop).await.unwrap_or(0)
    }

    /// Takes back the blobs of the conversations that went, those nothing names any more; `false` when that could not be recorded.
    async fn collect(&self) -> bool {
        let owed = self.lock().owed.clone();
        if owed.is_empty() {
            return true;
        }
        let Some(freed) = self.parts.conversations.collect(owed, &self.parts.work.stop).await else { return true };
        {
            let mut state = self.lock();
            state.owed.clear();
            state.change().sizes.lessen(&self.parts.data.join("blobs"), freed);
        }
        self.update(|run| run.freed_bytes += freed);
        self.record(Line::Collected(freed)).await
    }

    async fn finish(self: &Arc<Self>, ended: StorageCleanState, recorded: bool) {
        // Cut short by the end of the app: the next start ends it.
        let cut = self.parts.work.stop.is_cancelled();
        let at = wall_now_ms();
        if recorded && !cut {
            self.record(Line::Finish { state: ended, at }).await;
        }
        self.redraw().await;
        {
            let mut state = self.lock();
            state.working = false;
            state.surveyed = None;
            if let Some(run) = state.run.as_mut() {
                run.state = if cut { StorageCleanState::Interrupted } else { ended };
                run.current = None;
                run.finished_at = run.finished_at.or(Some(at));
                run.seq += 1;
            }
        }
        self.run_changed.notify_one();
        self.summary_changed.notify_one();
        self.refresh();
    }

    /// Ends the run the app's end cut short: the item it had begun is deleted once more, those after it stay.
    async fn recover(self: Arc<Self>, told: super::journal::Told) {
        while !self.parts.conversations.is_ready() {
            if self.is_stopped(READY_EVERY).await {
                return;
            }
        }
        let mut logs = self.logs.lock().await;
        let reserve = self.parts.reserve.clone();
        let make_room = move |lane: &InLane<MaintenanceIo>| {
            reserve.make_room(lane);
            Ok(())
        };
        self.owned(&self.parts.work.stop, make_room).await;
        let begun = told.begun.and_then(|at| Some((at, told.items.get(at)?)));
        self.prepare(&mut logs, begun.iter().map(|(_, item)| *item), &self.parts.work.stop).await;
        if let Some((at, item)) = begun {
            self.one(&mut logs, at, item).await;
        }
        self.collect().await;
        drop(logs);
        self.finish(told.run.state, !told.finished).await;
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
