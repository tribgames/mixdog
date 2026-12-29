//! The files of `<data>/tool-results/<session>`: what a tool's result held beyond what the model was shown, each named by the
//! SHA-256 of its content. A conversation's folder also keeps those the MCP servers gave the agents below it, marked by their
//! name: they go with the conversation alone, since any above the agent may name them.

use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use mixdog_js::hex_encode as hex;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use sha2::Digest;
use sha2::Sha256;

use crate::fsio::Access;
use crate::fsio::publish_file_with;

/// How the name of an agent's result in the folder of the conversation above it begins.
pub const AGENTS: &str = "agent_";

/// The name an agent's result `name` has in the folder of the conversation above it.
pub fn agents_name(name: &str) -> String {
    format!("{AGENTS}{name}")
}

/// Whether `path` is the result of an agent below the conversation in whose folder it lies.
pub fn is_an_agents(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(AGENTS))
}

/// Whether `name` is a result's: any text (earlier versions named some otherwise), or media, named by its digest.
pub fn is_result(name: &str) -> bool {
    let name = name.strip_prefix(AGENTS).unwrap_or(name);
    let media = |(stem, extension): (&str, &str)| {
        stem.len() == 64
            && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && (1..=8).contains(&extension.len())
            && extension.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    name.ends_with(".txt") || name.rsplit_once('.').is_some_and(media)
}

/// What a crash leaves of a file whose data never reached disk: only NUL and whitespace.
fn holds_no_data(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| matches!(b, 0 | b' ' | b'\t' | b'\n' | b'\r'))
}

enum State {
    Absent,
    Intact,
    /// A file a crash left without data: replaced whole.
    Damaged,
    /// Anything else (other bytes, a link, a directory, unreadable): evidence, never touched.
    Foreign,
}

/// Held while a result is checked for reuse and while a prune deletes: a reused result is
/// touched first, so a prune either sees it young or deletes it before the reuse finds it absent
/// and writes it again. A turn's tool result is never lost to a prune running beside it.
pub fn hold() -> MutexGuard<'static, ()> {
    static RESULTS: Mutex<()> = Mutex::new(());
    RESULTS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[allow(clippy::disallowed_methods, reason = "takes the durability lane's proof: it runs inside a lane job body")]
fn existing_state(lane: &InLane<DurabilityIo>, path: &Path, sha256: &str, bytes: u64) -> State {
    let info = match std::fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return State::Absent,
        Err(_) => return State::Foreign,
    };
    if !info.is_file() {
        return State::Foreign;
    }
    if info.len() != bytes {
        return if info.len() == 0 { State::Damaged } else { State::Foreign };
    }
    let Ok(mut file) = mixdog_fsio::File::open(lane, path) else {
        return State::Foreign;
    };
    let mut hash = Sha256::new();
    let mut blank = true;
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = match io::Read::read(&mut file, &mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return State::Foreign,
        };
        hash.update(&buf[..n]);
        blank &= holds_no_data(&buf[..n]);
    }
    if hex(&hash.finalize()) == sha256 {
        State::Intact
    } else if blank {
        State::Damaged
    } else {
        State::Foreign
    }
}

/// A reused result is young again: its mtime is now. Opened for its attributes alone: Windows unpacks a packed file that is opened
/// to write its data ([`crate::packed`]).
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "takes the durability lane's proof: it runs inside a lane job body")]
fn touch(_lane: &InLane<DurabilityIo>, path: &Path) {
    let mut options = std::fs::File::options();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES);
    #[cfg(not(windows))]
    options.write(true);
    if let Ok(file) = options.open(path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

/// Keeps `bytes`, whose digest is `sha256`, at `path`, a file of that content there reused; whether it is there, whole.
pub fn keep(lane: &InLane<DurabilityIo>, path: &Path, sha256: &str, bytes: &[u8]) -> bool {
    let len = bytes.len() as u64;
    let _held = hold();
    match existing_state(lane, path, sha256, len) {
        State::Intact => {
            touch(lane, path);
            true
        }
        State::Foreign => false,
        State::Damaged | State::Absent => {
            publish_file_with(path, bytes, Access::OwnerOnly).is_ok() && matches!(existing_state(lane, path, sha256, len), State::Intact)
        }
    }
}
