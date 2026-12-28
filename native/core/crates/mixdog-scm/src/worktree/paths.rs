//! Whether two spellings name one folder, or one inside the other. Whoever compares a few folders asks the disk for their real
//! places first. Where that cannot be done, over every stored session or under the gate's lock, a comparison uses what was learned
//! ([`learn`]) of the links to the store and to the folders turns run in.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::RwLock;

use mixdog_workspace::pathguard::canonical_path;
use mixdog_workspace::pathguard::share_form;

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

/// What lies in `path` is known by its real folder from here on. Reads the disk: on a lane.
pub fn learn(path: &Path) {
    let (spelled, real) = (path_key(path), path_key(&canonical_path(path)));
    if through_links(spelled.clone()) != real {
        LINKED.write().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(spelled, real);
    }
}

/// The one key of a folder, however it is spelled: a mapped drive's is its share's.
pub fn folder_key(path: &str) -> String {
    through_links(path_key(&share_form(Path::new(path))))
}

pub fn same_path(left: &str, right: &str) -> bool {
    folder_key(left) == folder_key(right)
}

/// `child` is `parent` itself or lies inside it.
pub fn is_within(parent: &str, child: &str) -> bool {
    let (base, target) = (folder_key(parent), folder_key(child));
    target.strip_prefix(&base).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
