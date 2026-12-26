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
use mixdog_app_protocol::v2::storage::StorageRefusal;
use mixdog_app_protocol::v2::storage::StorageSummary;
use mixdog_core_api::CoreError;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::invalid;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::TaskClass;
use mixdog_rt::time::Instant;
use mixdog_rt::time::wall_now_ms;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::conversations::ConversationKeeper;
use super::conversations::Conversations;
use super::journal::Chosen;
use super::journal::Journal;
use super::journal::Line;
use super::keepers::Around;
use super::keepers::Found;
use super::keepers::Keeper;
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
    /// The app ends.
    pub stop: CancellationToken,
}

/// The last measurement, in its file as it is.
#[derive(Default, Serialize, Deserialize)]
struct Measurement {
    version: u32,
    at: Option<i64>,
    found: BTreeMap<StorageKind, Vec<Found>>,
    sizes: Sizes,
}

const VERSION: u32 = 1;

#[derive(Default)]
struct State {
    measured: Measurement,
    around: Around,
    /// Kinds some size of which is not known.
    pending: BTreeSet<StorageKind>,
    /// Made of the above when it is asked for.
    view: Option<Arc<View>>,
    /// The measurement under way.
    survey: Option<CancellationToken>,
    surveyed: Option<Instant>,
    run: Option<StorageCleanRun>,
    cancel: CancellationToken,
    working: bool,
    /// Blobs of deleted conversations that are still to be taken back.
    owed: Vec<String>,
}

#[derive(Default)]
struct View {
    /// Largest first, each with what its keeper finds it by.
    items: Vec<(StorageItem, String)>,
    kinds: Vec<StorageKindUsage>,
    total: u64,
    safe_bytes: u64,
    safe_count: u32,
}

pub struct House {
    parts: Parts,
    folder: PathBuf,
    journal: Journal,
    roots: HashMap<&'static str, StorageKind>,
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

impl House {
    /// The page's state as the last measurement and the last run left it.
    #[allow(clippy::disallowed_types, reason = "see House::logs")]
    pub async fn open(parts: Parts) -> Arc<Self> {
        let folder = parts.data.join("storage");
        let journal = Journal::new(&folder);
        let (file, record) = (folder.join("measured.json"), journal.clone());
        let read = on_lane(parts.lane, &parts.stop, move |lane| {
            let measured = mixdog_fsio::read(lane, &file).ok().and_then(|text| serde_json::from_slice::<Measurement>(&text).ok());
            (measured.filter(|measured| measured.version == VERSION), record.read(lane))
        });
        let (measured, told) = read.await.unwrap_or_default();
        let measured = measured.unwrap_or_else(|| Measurement { version: VERSION, ..Measurement::default() });
        let mut state = State {
            pending: parts.keepers.iter().map(|keeper| keeper.kind()).filter(|kind| !measured.found.contains_key(kind)).collect(),
            measured,
            ..State::default()
        };
        if let Some(told) = &told {
            let mut run = told.run.clone();
            if !told.finished {
                run.state = StorageCleanState::Running;
            }
            state.run = Some(run);
            state.owed.clone_from(&told.blobs);
        }
        // No other deletion begins before what an earlier start left is ended.
        let told = told.filter(|told| !told.finished || !told.blobs.is_empty());
        state.working = told.is_some();
        let roots = parts.keepers.iter().flat_map(|keeper| keeper.roots().iter().map(|root| (*root, keeper.kind()))).collect();
        let logs = tokio::sync::Mutex::new(None);
        let house =
            Arc::new(Self { folder, journal, roots, state: Mutex::new(state), logs, run_changed: Notify::new(), summary_changed: Notify::new(), parts });
        let (runs, summaries) = (house.clone(), house.clone());
        drop(mixdog_rt::spawn("storage-run-news", TaskClass::Work, async move {
            runs.tell(&runs.run_changed, RUN_PAUSE, || runs.lock().run.clone().map(News::Clean)).await;
        }));
        drop(mixdog_rt::spawn("storage-summary-news", TaskClass::Work, async move {
            summaries.tell(&summaries.summary_changed, SUMMARY_PAUSE, || Some(News::Summary(summaries.summary()))).await;
        }));
        if let Some(told) = told {
            let house = house.clone();
            drop(mixdog_rt::spawn("storage-recover", TaskClass::Work, async move { house.recover(told).await }));
        }
        house
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn tell(&self, changed: &Notify, pause: Duration, news: impl Fn() -> Option<News>) {
        loop {
            tokio::select! {
                biased;
                () = self.parts.stop.cancelled() => return,
                () = changed.notified() => {}
            }
            if let Some(news) = news() {
                (self.parts.announce)(news);
            }
            mixdog_rt::time::sleep(pause).await;
        }
    }

    // ---- What is shown ----------------------------------------------------------------------------------------------------

    fn kind_of(&self, path: &Path) -> Option<StorageKind> {
        let below = path.strip_prefix(&self.parts.data).ok()?;
        let first = below.components().next()?.as_os_str().to_str();
        Some(first.and_then(|name| self.roots.get(name)).copied().unwrap_or(StorageKind::Other))
    }

    fn view(&self) -> Arc<View> {
        let mut state = self.lock();
        if let Some(view) = &state.view {
            return view.clone();
        }
        let view = Arc::new(self.viewed(&state));
        state.view = Some(view.clone());
        view
    }

    fn viewed(&self, state: &State) -> View {
        let mut view = View::default();
        let mut outside: HashMap<&Path, StorageKind> = HashMap::new();
        for keeper in &self.parts.keepers {
            let kind = keeper.kind();
            for found in state.measured.found.get(&kind).into_iter().flatten() {
                let (mut bytes, mut known) = (found.beside, found.whole);
                for path in &found.paths {
                    let mut measured = state.measured.sizes.below(path).peekable();
                    known &= measured.peek().is_some();
                    bytes += measured.map(|(_, size)| size.own).sum::<u64>();
                    if !path.starts_with(&self.parts.data) {
                        outside.insert(path, kind);
                    }
                }
                let item = StorageItem {
                    id: found.id.clone(),
                    kind,
                    name: found.name.clone(),
                    detail: found.detail.clone(),
                    bytes,
                    measuring: !known && state.pending.contains(&kind),
                    safe: found.safe && found.in_use.is_none(),
                    in_use: found.in_use,
                };
                view.items.push((item, found.subject.clone()));
            }
        }
        view.items.sort_by(|(a, _), (b, _)| b.bytes.cmp(&a.bytes).then_with(|| a.id.cmp(&b.id)));
        let mut totals: BTreeMap<StorageKind, u64> = BTreeMap::new();
        let mut counted = HashSet::new();
        for (path, size) in state.measured.sizes.iter() {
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
                measuring: state.pending.contains(&kind),
                cleanable: view.items.iter().any(|(item, _)| item.kind == kind && item.in_use.is_none()),
            })
            .collect();
        for (item, _) in view.items.iter().filter(|(item, _)| item.safe) {
            view.safe_bytes += item.bytes;
            view.safe_count += 1;
        }
        view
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
    pub fn preview(&self, ids: &[String]) -> Result<StorageCleanPreview, CoreError> {
        let chosen = chosen(ids)?;
        let (view, refs) = (self.view(), self.lock().around.refs.clone());
        let (mut preview, mut shown) = (StorageCleanPreview { count: 0, bytes: 0, conversations: None }, HashSet::new());
        for (item, subject) in view.items.iter().filter(|(item, _)| item.in_use.is_none() && chosen.contains(item.id.as_str())) {
            preview.count += 1;
            preview.bytes += item.bytes;
            if let Some(refs) = &refs {
                match item.kind {
                    StorageKind::Media => shown.extend(refs.asset_holders(subject)),
                    StorageKind::Attachments => shown.extend(refs.attachment_holders(subject)),
                    _ => {}
                }
            }
        }
        preview.conversations = refs.is_some().then(|| count(shown.len()));
        Ok(preview)
    }

    fn keeper(&self, tag: &str) -> Option<&Arc<dyn Keeper>> {
        self.parts.keepers.iter().find(|keeper| keeper.tag() == tag)
    }

    // ---- The measurement --------------------------------------------------------------------------------------------------

    /// Measures anew behind the caller, unless the last measurement is fresh or something is at work.
    pub fn refresh(self: &Arc<Self>) {
        let stop = self.parts.stop.child_token();
        {
            let mut state = self.lock();
            if state.working || state.survey.is_some() || state.surveyed.is_some_and(|at| at.elapsed() < STALE) {
                return;
            }
            state.survey = Some(stop.clone());
        }
        let house = self.clone();
        drop(mixdog_rt::spawn("storage-survey", TaskClass::Work, async move {
            house.survey(&stop).await;
            {
                let mut state = house.lock();
                state.survey = None;
                if !stop.is_cancelled() {
                    state.surveyed = Some(Instant::now());
                }
            }
            house.summary_changed.notify_one();
        }));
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
        if self.read_logs(&mut logs, stop).await.is_some_and(|changed| changed || !known) && self.look_around(logs.as_ref(), stop).await {
            for keeper in self.parts.keepers.iter().filter(|keeper| keeper.names_refs()) {
                self.measure(keeper, stop).await;
            }
        }
        if stop.is_cancelled() {
            return;
        }
        let written = {
            let mut state = self.lock();
            state.measured.at = Some(wall_now_ms());
            serde_json::to_vec(&state.measured)
        };
        let file = self.folder.join("measured.json");
        let saved = match written {
            Ok(text) => on_lane(self.parts.lane, stop, move |lane| super::write(lane, &file, &text)).await.unwrap_or(Ok(())),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = saved {
            tracing::warn!(%error, "the measurement of the data folder was not kept");
        }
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

    /// Reads the logs that changed; whether any did.
    async fn read_logs(&self, logs: &mut Option<Logs>, stop: &CancellationToken) -> Option<bool> {
        let mut read = logs.clone().unwrap_or_default();
        let changed = read.refresh(self.parts.lane, &self.parts.data, stop).await?;
        *logs = Some(read.clone());
        if changed {
            let file = self.refs_file();
            if let Some(Err(error)) = on_lane(self.parts.lane, stop, move |lane| read.save(lane, &file)).await {
                tracing::warn!(%error, "what the conversations name was not kept");
            }
        }
        Some(changed)
    }

    /// Asks which conversations there are, with what `logs` tells of them; `false` when they cannot be told.
    async fn look_around(&self, logs: Option<&Logs>, stop: &CancellationToken) -> bool {
        let refs: Option<Arc<Refs>> = match logs.cloned() {
            Some(logs) => on_lane(self.parts.lane, stop, move |_| Arc::new(logs.together())).await,
            None => None,
        };
        match self.parts.conversations.sessions().await {
            Ok(sessions) => {
                let sessions = Arc::new(sessions.into_iter().map(|session| (session.id.clone(), session)).collect());
                self.lock().around = Around { sessions, refs };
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
                    state.measured.found.insert(kind, found);
                }
                Err(why) => tracing::warn!(?kind, why, "what is stored was not listed"),
            }
            state.view = None;
            let found = state.measured.found.entry(kind).or_default();
            let of = |running: bool| {
                found.iter().filter(move |found| !running || found.in_use == Some(StorageRefusal::Running)).flat_map(|found| found.paths.clone())
            };
            (of(false).collect(), of(true).collect())
        };
        let roots: Vec<PathBuf> = keeper.roots().iter().map(|root| self.parts.data.join(root)).collect();
        let Some(leaves) = on_lane(self.parts.lane, stop, move |lane| sizes::leaves(lane, &roots, &items)).await else { return };
        let mut due: Vec<Due> = {
            let mut state = self.lock();
            let kept: HashSet<&Path> = leaves.iter().map(PathBuf::as_path).collect();
            state.measured.sizes.keep_only(|path| self.kind_of(path) == Some(kind), &kept);
            state.view = None;
            let known = |path: &PathBuf| state.measured.sizes.known(path);
            let due: Vec<Due> = leaves.iter().map(|path| Due { known: known(path), in_use: in_use.contains(path), path: path.clone() }).collect();
            if due.iter().any(|due| due.known.is_none()) {
                state.pending.insert(kind);
            }
            due
        };
        self.summary_changed.notify_one();
        while !due.is_empty() {
            let halt = stop.clone();
            let turn = on_lane(self.parts.lane, stop, move |lane| (sizes::measure_some(lane, &mut due, mixdog_rt::wall_clock!(), &halt), due)).await;
            let Some((Some(measured), left)) = turn else { return };
            due = left;
            if !measured.is_empty() {
                let mut state = self.lock();
                state.measured.sizes.put(measured);
                state.view = None;
                drop(state);
                self.summary_changed.notify_one();
            }
        }
        let mut state = self.lock();
        // Without what they name, no conversation's own blobs are known.
        if kind != StorageKind::Conversations || around.refs.is_some() {
            state.pending.remove(&kind);
        }
        state.view = None;
    }

    // ---- The deletion -----------------------------------------------------------------------------------------------------

    /// Starts the deletion of `ids` and answers before the first goes. While one runs it is answered instead.
    pub fn clean(self: &Arc<Self>, ids: Vec<String>, kind: Option<StorageKind>, force: bool) -> Result<StorageCleanStarted, CoreError> {
        let mut seen = chosen(&ids)?;
        let of_place = |item: &StorageItem| kind.map_or(item.safe, |kind| item.kind == kind && item.in_use.is_none());
        if !self.parts.conversations.is_ready() {
            return Err(failed(DOMAIN, "The conversations are still being updated. Try again once that is done."));
        }
        let view = self.view();
        let left = count(view.items.iter().filter(|(item, _)| of_place(item) && !seen.contains(item.id.as_str())).count());
        // By which it is, so that one that changed since it was listed is still known by its name.
        let which = |id: &str| parsed(id).map(|(tag, _, subject)| (tag.to_owned(), subject.to_owned()));
        let listed: HashMap<_, _> = view.items.iter().filter_map(|(item, subject)| Some((which(&item.id)?, (item, subject)))).collect();
        let items: Vec<Chosen> = ids
            .iter()
            .filter(|id| seen.remove(id.as_str()))
            .map(|id| {
                let item = which(id).and_then(|which| listed.get(&which));
                let kind = item.map(|(item, _)| item.kind).or_else(|| parsed(id).and_then(|(tag, ..)| self.keeper(tag)).map(|keeper| keeper.kind()));
                let name = item.map(|(item, _)| item.name.clone()).unwrap_or_default();
                Chosen { id: id.clone(), subject: item.map(|(_, subject)| (*subject).clone()), kind, name }
            })
            .collect();
        let run = StorageCleanRun {
            run_id: uuid::Uuid::new_v4().to_string(),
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
            state.cancel = self.parts.stop.child_token();
            state.run = Some(run.clone());
            if let Some(survey) = &state.survey {
                survey.cancel();
            }
            state.cancel.clone()
        };
        self.run_changed.notify_one();
        let (house, told) = (self.clone(), run.clone());
        drop(mixdog_rt::spawn("storage-clean", TaskClass::Work, async move { house.work(&told, items, force, &cancel).await }));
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
        let written = on_lane(self.parts.lane, &CancellationToken::new(), move |lane| journal.add(lane, &line)).await;
        match written {
            Some(Ok(())) => true,
            Some(Err(error)) => {
                tracing::warn!(%error, "the record of the deletion could not be written");
                false
            }
            None => false,
        }
    }

    async fn work(self: &Arc<Self>, run: &StorageCleanRun, items: Vec<Chosen>, force: bool, cancel: &CancellationToken) {
        let mut logs = self.logs.lock().await;
        let (journal, owed) = (self.journal.clone(), self.lock().owed.clone());
        let line = Line::Run { run: run.run_id.clone(), kind: run.kind, at: run.started_at, force, items: items.clone() };
        let started = on_lane(self.parts.lane, &CancellationToken::new(), move |lane| journal.start(lane, &line, owed)).await;
        let ended = if matches!(started, Some(Ok(()))) {
            self.each(&mut logs, &items, force, cancel).await
        } else {
            tracing::warn!(?started, "nothing is deleted: the record of it could not be written");
            StorageCleanState::Failed
        };
        drop(logs);
        self.finish(ended, true).await;
    }

    async fn each(&self, logs: &mut Option<Logs>, items: &[Chosen], force: bool, cancel: &CancellationToken) -> StorageCleanState {
        let named = |item: &Chosen| self.parts.keepers.iter().any(|keeper| Some(keeper.kind()) == item.kind && keeper.names_refs());
        if items.iter().any(named) {
            self.load(logs, cancel).await;
            self.read_logs(logs, cancel).await;
        }
        self.look_around(logs.as_ref(), cancel).await;
        for (at, item) in items.iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            self.update(|run| run.current = Some(item.name.clone()));
            if !self.one(at, item, force).await {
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
    async fn one(&self, at: usize, item: &Chosen, force: bool) -> bool {
        let found = parsed(&item.id).and_then(|(tag, hash, _)| Some((self.keeper(tag)?, hash, item.subject.as_deref()?)));
        let (freed, refused) = match found {
            None => (0, Some(StorageRefusal::Changed.into())),
            Some((keeper, hash, subject)) => {
                let Some(told) = self.remove(at, keeper, hash, subject, force).await else { return false };
                told
            }
        };
        if refused.is_some() && self.parts.stop.is_cancelled() {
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

    /// The bytes that went, and why not all did; `None` when the intent could not be recorded: nothing was touched then.
    async fn remove(&self, at: usize, keeper: &Arc<dyn Keeper>, hash: &str, subject: &str, force: bool) -> Option<(u64, Option<Refused>)> {
        let kind = keeper.kind();
        let mut around = self.lock().around.clone();
        if matches!(kind, StorageKind::Conversations | StorageKind::AgentWork) {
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
        let removal = Removal { subject, same: &same, force, around: &around, cancel: &self.parts.stop };
        let refused = keeper.remove(&removal).await.err();
        let touched =
            refused.as_ref().is_none_or(|Refused(reason, _)| matches!(reason, StorageRefusal::Locked | StorageRefusal::Refused | StorageRefusal::Unknown));
        let freed = if touched { self.look_again(paths).await } else { 0 };
        if refused.is_none() {
            let mut state = self.lock();
            if let Some(found) = state.measured.found.get_mut(&kind) {
                found.retain(|found| found.subject != subject);
            }
            state.view = None;
        }
        Some((freed, refused))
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
        let stop = self.parts.stop.clone();
        let seen = on_lane(self.parts.lane, &self.parts.stop, move |lane| sizes::again(lane, known, mixdog_rt::wall_clock!(), &stop)).await;
        let mut state = self.lock();
        state.view = None;
        seen.map_or(0, |seen| state.measured.sizes.again(seen))
    }

    /// Takes back the blobs of the conversations that went, those nothing names any more; `false` when that could not be recorded.
    async fn collect(&self) -> bool {
        let owed = self.lock().owed.clone();
        if owed.is_empty() {
            return true;
        }
        let Some(freed) = self.parts.conversations.collect(owed, &self.parts.stop).await else { return true };
        {
            let mut state = self.lock();
            state.owed.clear();
            state.measured.sizes.lessen(&self.parts.data.join("blobs"), freed);
            state.view = None;
        }
        self.update(|run| run.freed_bytes += freed);
        self.record(Line::Collected(freed)).await
    }

    async fn finish(self: &Arc<Self>, ended: StorageCleanState, recorded: bool) {
        // Cut short by the end of the app: the next start ends it.
        let cut = self.parts.stop.is_cancelled();
        let at = wall_now_ms();
        if recorded && !cut {
            self.record(Line::Finish { state: ended, at }).await;
        }
        {
            let mut state = self.lock();
            state.working = false;
            state.surveyed = None;
        }
        self.update(|run| {
            run.state = if cut { StorageCleanState::Interrupted } else { ended };
            run.current = None;
            run.finished_at = run.finished_at.or(Some(at));
        });
        self.summary_changed.notify_one();
        self.refresh();
    }

    /// Ends the run the app's end cut short: the item it had begun is deleted once more, those after it stay.
    async fn recover(self: Arc<Self>, told: super::journal::Told) {
        while !self.parts.conversations.is_ready() {
            tokio::select! {
                biased;
                () = self.parts.stop.cancelled() => return,
                () = mixdog_rt::time::sleep(READY_EVERY) => {}
            }
        }
        let mut logs = self.logs.lock().await;
        self.load(&mut logs, &self.parts.stop).await;
        self.look_around(logs.as_ref(), &self.parts.stop).await;
        if let Some((at, item)) = told.begun.and_then(|at| Some((at, told.items.get(at)?))) {
            self.one(at, item, told.force).await;
        }
        self.collect().await;
        drop(logs);
        self.finish(told.run.state, !told.finished).await;
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
