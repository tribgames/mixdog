//! Whether two spellings name one folder, or one inside the other. Sessions, jobs and terminals name their folder as they were
//! given it, git and the records may name the same one behind a link. The disk is asked where a checkout or the store is
//! ([`canonical`]); a comparison only uses what was learned there, so it is cheap enough for a loop over every session.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::RwLock;

use mixdog_workspace::pathguard::canonical_path;

use crate::locks::path_key;

/// The real folder of each spelling that leads to it through a link, both as [`path_key`] writes them.
static LINKED: RwLock<BTreeMap<String, String>> = RwLock::new(BTreeMap::new());

fn through_links(key: String) -> String {
    let linked = LINKED.read().unwrap_or_else(|poisoned| poisoned.into_inner());
    if linked.is_empty() {
        return key;
    }
    let real = std::iter::successors(Some(key.as_str()), |at| at.rsplit_once('/').map(|(up, _)| up))
        .find_map(|at| linked.get(at).map(|real| format!("{real}{}", &key[at.len()..])));
    real.unwrap_or(key)
}

/// Node's `canonicalPath`; what lies in `path` is known by its real folder from here on. Reads the disk: on a lane.
pub fn canonical(path: &Path) -> PathBuf {
    let real = canonical_path(path);
    let (spelled, real_key) = (path_key(path), path_key(&real));
    if through_links(spelled.clone()) != real_key {
        LINKED.write().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(spelled, real_key);
    }
    real
}

/// The one key of a folder, however it is spelled.
pub fn folder_key(path: &str) -> String {
    through_links(path_key(Path::new(path)))
}

pub fn same_path(left: &str, right: &str) -> bool {
    folder_key(left) == folder_key(right)
}

/// `child` is `parent` itself or lies inside it.
pub fn is_within(parent: &str, child: &str) -> bool {
    let (base, target) = (folder_key(parent), folder_key(child));
    target.strip_prefix(&base).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
