//! What the page is shown of a measurement: the items, largest first, by their ids, and the sums of each kind.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;

use mixdog_app_protocol::v2::storage::StorageItem;
use mixdog_app_protocol::v2::storage::StorageKind;
use mixdog_app_protocol::v2::storage::StorageKindUsage;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;

use super::keepers::Found;
use super::sizes::Sizes;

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

/// The hex digits of an id that tell what the item was like, and those that tell which it is.
pub const STAMP_DIGITS: usize = 12;
const SUBJECT_DIGITS: usize = 16;

/// The id of an item: its keeper, what it was like when it was listed, and which it is. Short: 5000 of them fit one frame.
pub fn id_of(tag: &str, stamp: &str, subject: &str) -> String {
    format!("{tag}{}{}", hash_of(stamp, STAMP_DIGITS), hash_of(subject, SUBJECT_DIGITS))
}

pub fn hash_of(text: &str, digits: usize) -> String {
    sha2::Sha256::digest(text.as_bytes())[..digits / 2].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The parts of [`id_of`].
pub fn parsed(id: &str) -> Option<(&str, &str, &str)> {
    let (tag, hashes) = id.split_at_checked(1)?;
    let (stamp, subject) = hashes.split_at_checked(STAMP_DIGITS)?;
    (subject.len() == SUBJECT_DIGITS).then_some((tag, stamp, subject))
}

/// Which item `id` is of, however it was: one that changed since it was listed is still known by it.
pub fn which(id: &str) -> Option<String> {
    parsed(id).map(|(tag, _, subject)| format!("{tag}{subject}"))
}

/// The last measurement, in its file as it is.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Measurement {
    pub version: u32,
    pub at: Option<i64>,
    pub found: BTreeMap<StorageKind, Vec<Found>>,
    pub sizes: Sizes,
}

#[derive(Default)]
pub struct View {
    /// How often what is known had changed when it was made.
    pub of: u64,
    /// Largest first, each with what its keeper finds it by.
    pub items: Vec<(StorageItem, String)>,
    /// Where in `items` each is, by which it is ([`which`]).
    pub by: HashMap<String, usize>,
    pub kinds: Vec<StorageKindUsage>,
    /// The kinds some of which could not be read: their sums are lower bounds.
    pub partial: BTreeSet<StorageKind>,
    pub total: u64,
    pub safe_bytes: u64,
    pub safe_count: u32,
}

/// Where the kinds are in the data folder.
pub struct Places {
    pub data: PathBuf,
    /// In the order of the keepers.
    pub kinds: Vec<StorageKind>,
    pub roots: HashMap<&'static str, StorageKind>,
}

impl Places {
    pub fn kind_of(&self, path: &Path) -> Option<StorageKind> {
        let below = path.strip_prefix(&self.data).ok()?;
        let first = below.components().next()?.as_os_str().to_str();
        Some(first.and_then(|name| self.roots.get(name)).copied().unwrap_or(StorageKind::Other))
    }

    /// Whether the files at `path` have one name each, or count here by the one: those the app writes and shares with nobody.
    pub fn is_single(&self, path: &Path) -> bool {
        let single = [StorageKind::Conversations, StorageKind::Media, StorageKind::AgentWork];
        self.kind_of(path).is_some_and(|kind| single.contains(&kind))
    }

    pub fn view(&self, measured: &Measurement, pending: &BTreeSet<StorageKind>, of: u64) -> View {
        let mut view = View { of, ..View::default() };
        let mut outside: HashMap<&Path, StorageKind> = HashMap::new();
        for kind in &self.kinds {
            for found in measured.found.get(kind).into_iter().flatten() {
                mixdog_rt::job_progress();
                let (mut bytes, mut known, mut partial) = (found.beside, found.whole, false);
                for path in &found.paths {
                    let mut sizes = measured.sizes.below(path).peekable();
                    let is_measured = sizes.peek().is_some();
                    known &= is_measured;
                    partial |= !is_measured && measured.sizes.is_open(path);
                    for (_, size) in sizes {
                        bytes += size.own;
                        partial |= size.partial;
                    }
                    if !path.starts_with(&self.data) {
                        outside.insert(path, *kind);
                    }
                }
                if *kind == StorageKind::Attachments && bytes == 0 && known && !partial {
                    // Another name of its blob: nothing comes of deleting it.
                    continue;
                }
                let item = StorageItem {
                    id: found.id.clone(),
                    subject: which(&found.id).unwrap_or_default(),
                    kind: *kind,
                    name: found.name.clone(),
                    detail: found.detail.clone(),
                    bytes,
                    measuring: partial || (!known && pending.contains(kind)),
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
            // The other name of an attachment's copy is its blob, which counts with the conversations.
            let linked = size.linked.iter().filter(|(volume, number, _)| kind != StorageKind::Attachments && counted.insert((*volume, *number)));
            let linked = linked.map(|(.., bytes)| bytes).sum::<u64>();
            *totals.entry(kind).or_default() += size.own + linked;
            if size.partial {
                view.partial.insert(kind);
            }
        }
        view.total = totals.values().sum();
        view.kinds = KINDS
            .into_iter()
            .map(|kind| StorageKindUsage {
                kind,
                bytes: totals.get(&kind).copied().unwrap_or_default(),
                measuring: pending.contains(&kind) || view.partial.contains(&kind),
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
