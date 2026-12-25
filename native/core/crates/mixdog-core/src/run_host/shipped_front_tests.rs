//! The texts this app ships at the front of every conversation, by hash: the eager tools' definitions and the prompt's rules.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mixdog_tools::policy::surface::SESSION_CLASS_POLICIES;
use sha2::{Digest as _, Sha256};

fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("a source folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|found| found == extension) {
            out.push(path);
        }
    }
}

fn text_of(path: &Path) -> String {
    std::fs::read_to_string(path).expect("a source file").replace("\r\n", "\n")
}

fn hash(text: String) -> String {
    Sha256::digest(text).iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

fn shipped() -> BTreeMap<String, String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("the crates folder");
    let rules = crates.ancestors().nth(3).expect("the repository").join("src").join("rules");
    let mut front = BTreeMap::new();
    let mut found = Vec::new();
    files(&rules, "md", &mut found);
    for path in found {
        let name = path.strip_prefix(&rules).expect("under the rules").to_string_lossy().replace('\\', "/");
        front.insert(format!("rules/{name}"), hash(text_of(&path)));
    }
    let mut specs = Vec::new();
    files(&crates.join("mixdog-tools").join("src"), "json", &mut specs);
    let eager: BTreeSet<&str> = SESSION_CLASS_POLICIES.iter().flat_map(|class| class.eager_tools).copied().collect();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = mixdog_tools::web::WebLanes { extract: tokens.cpu_interactive, dns: tokens.interactive_io };
    let web = mixdog_tools::web::WebService::new(mixdog_tools::web::WebConfig::new("0", lanes)).expect("the web tools").tools();
    for tool in eager {
        if let Some(web) = web.iter().find(|web| web.spec().name == tool) {
            front.insert(format!("tools/{tool}"), hash(web.spec().definition().to_string()));
            continue;
        }
        let of_tool: Vec<&PathBuf> = specs
            .iter()
            .filter(|path| path.parent().and_then(Path::file_name).is_some_and(|dir| dir == "specs" || dir == "defs"))
            .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.split('.').next() == Some(tool)))
            .collect();
        assert!(!of_tool.is_empty(), "no definition file of {tool}");
        for path in of_tool {
            front.insert(format!("tools/{}", path.file_name().expect("a name").to_string_lossy()), hash(text_of(path)));
        }
    }
    front
}

#[test]
fn a_change_of_the_shipped_front_is_decided_on() {
    let recorded: BTreeMap<String, String> = serde_json::from_str(include_str!("shipped_front.json")).expect("the recorded hashes");
    let now = shipped();
    let names: BTreeSet<&String> = recorded.keys().chain(now.keys()).collect();
    let changed: Vec<String> = names
        .into_iter()
        .filter(|name| recorded.get(*name) != now.get(*name))
        .map(|name| format!("  \"{name}\": \"{}\"", now.get(name).map_or("(gone)", String::as_str)))
        .collect();
    assert!(
        changed.is_empty(),
        "Running conversations keep the front they were sent for up to seven days, so decide whether they may go on with the old text: if so, record the new hashes in shipped_front.json; if not (a parameter that means something else, a rule that must arrive at once), raise PREFIX_SAFETY_REVISION in sent_list.rs as well:\n{}",
        changed.join(",\n")
    );
}
