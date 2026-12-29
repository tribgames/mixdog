//! `ArtifactStore` over the data dir: `<data>/tool-results/<session>/<sha256>.txt`, owner-only,
//! content-addressed and verified, exactly as the earlier runtime laid it out (the model sees
//! the path, so it is part of the contract).

use std::path::Path;
use std::path::PathBuf;

use async_trait::async_trait;
use mixdog_agent::offload::Artifact;
use mixdog_agent::offload::ArtifactStore;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_rt::{CancellationToken, DurabilityIo, InLane, LaneToken};
use mixdog_statefile::Last;
use mixdog_store::tool_results;
use sha2::Digest;
use sha2::Sha256;

/// Session ids are path segments (the reference sets name sessions by them too).
pub use mixdog_store::offload_sources::safe_segment;

fn split_lines(text: &str) -> usize {
    if text.is_empty() { 0 } else { text.bytes().filter(|b| *b == b'\n').count() + 1 }
}

/// The path as shown to the model (`normalizeOutputPath`: forward slashes and an uppercase drive
/// letter on Windows).
fn display(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if !cfg!(windows) {
        return text;
    }
    let text = text.replace('\\', "/");
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(d), Some(':')) if d.is_ascii_lowercase() => format!("{}{}", d.to_ascii_uppercase(), &text[1..]),
        _ => text,
    }
}

use mixdog_js::hex_encode as hex;

/// Only a sidecar at least this old can be pruned (`OFFLOAD_PRUNE_MIN_AGE_MS`).
const PRUNE_MIN_AGE_MS: u64 = 10 * 60 * 1000;

/// The `\b(agent_)?[a-f0-9]{64}\.[A-Za-z0-9]{1,8}\b` names in `text`, in order.
fn sidecar_names(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let mut names = Vec::new();
    let mut i = 0;
    while i + 66 <= bytes.len() {
        let start = if bytes[..i].ends_with(tool_results::AGENTS.as_bytes()) { i - tool_results::AGENTS.len() } else { i };
        let named = (start == 0 || !word(bytes[start - 1])) && bytes[i..i + 64].iter().all(|b| hex(*b)) && bytes[i + 64] == b'.';
        let end = if named { i + 65 + bytes[i + 65..].iter().take_while(|b| word(**b)).count() } else { i };
        if named && tool_results::is_result(&text[start..end]) {
            names.push(text[start..end].to_owned());
            i = end;
        } else {
            i += 1;
        }
    }
    names
}

#[allow(clippy::disallowed_methods, reason = "takes the durability lane's proof: it runs inside a lane job body")]
fn listed_sidecars(_lane: &InLane<DurabilityIo>, dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries.flatten().filter(|entry| tool_results::is_result(&entry.file_name().to_string_lossy())).map(|entry| entry.path()).collect()
}

/// Every archive a prune has read, in order (tests count them).
#[cfg(test)]
static ARCHIVE_READS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test setup writes and reads fixture files")]
mod tests {
    use super::*;

    impl ToolResultArtifacts {
        async fn prune(&self, candidates: Vec<PathBuf>, transcripts: String, copies: impl Future<Output = Option<String>> + Send, now_ms: u64) {
            self.prune_guarded(candidates, transcripts, copies, unguarded(), now_ms).await;
        }
    }

    fn io() -> ToolIo {
        let tokens = mixdog_rt::testing::tokens();
        ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io }
    }
    #[tokio::test]
    async fn persist_lays_the_file_out_as_the_earlier_runtime_did() {
        let data = tempfile::tempdir().unwrap();
        let store = ToolResultArtifacts::new(io(), data.path(), "sess_1/../x");
        let text = "a\nb\nc";
        let preview = store.preview(text).await.unwrap();
        assert!(!data.path().join("tool-results").exists(), "a preview creates nothing");
        let artifact = store.persist(text).await.unwrap();
        // sha256("a\nb\nc")
        assert_eq!(artifact.sha256, hex(&Sha256::digest(b"a\nb\nc")));
        assert_eq!(artifact.sha256, preview.sha256);
        assert_eq!(artifact.lines, 3);
        let file = data.path().join("tool-results").join("sess_1____x").join(format!("{}.txt", artifact.sha256));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert_eq!(artifact.display_path, display(&file));
        assert_eq!(artifact.path, file.to_string_lossy());
        // an intact file is reused; a data-free one is replaced; a foreign one refuses
        assert!(store.persist(text).await.is_some());
        std::fs::write(&file, vec![0u8; text.len()]).unwrap();
        assert!(store.persist(text).await.is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        std::fs::write(&file, "x\ny\nz").unwrap();
        assert!(store.persist(text).await.is_none());
    }
    #[tokio::test]
    async fn no_session_means_no_artifact() {
        let data = tempfile::tempdir().unwrap();
        assert!(ToolResultArtifacts::new(io(), data.path(), "").persist("x").await.is_none());
    }
    /// `pruneOffloadSession` (taken over from `replay-k1-tools-scm` d43b635b38): an old sidecar the transcript names
    /// (by path or name), or that an archive it names names, stays; an old unnamed one goes; a young one stays whatever
    /// names it.
    #[tokio::test]
    async fn a_compaction_prunes_the_old_sidecars_the_live_transcript_no_longer_reaches() {
        let data = tempfile::tempdir().unwrap();
        let store = ToolResultArtifacts::new(io(), data.path(), "sess_p");
        let dir = data.path().join("tool-results/sess_p");
        std::fs::create_dir_all(&dir).unwrap();
        let name = |c: char| format!("{}.txt", c.to_string().repeat(64));
        let (shown, chained, gone, young) = (name('a'), name('b'), name('c'), name('d'));
        let (named_media, unnamed_media) = (format!("{}.mp3", "e".repeat(64)), format!("{}.zip", "f".repeat(64)));
        let [agents, unnamed_agents] = [&named_media, &unnamed_media].map(|name| tool_results::agents_name(name));
        std::fs::write(dir.join(&agents), [0xff]).unwrap();
        std::fs::write(dir.join(&unnamed_agents), [0xff]).unwrap();
        std::fs::write(dir.join(&shown), format!("see {chained}, {named_media}, sess_p/{agents}")).unwrap();
        std::fs::write(dir.join(&named_media), [0xff]).unwrap();
        std::fs::write(dir.join(&unnamed_media), [0xff]).unwrap();
        std::fs::write(dir.join(&chained), "end").unwrap();
        std::fs::write(dir.join(&gone), "old").unwrap();
        std::fs::write(dir.join(&young), "new").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(11 * 60);
        for file in [&shown, &chained, &gone, &named_media, &unnamed_media, &agents, &unnamed_agents] {
            std::fs::File::options().write(true).open(dir.join(file)).unwrap().set_modified(old).unwrap();
        }
        let haystack = serde_json::json!([{"content": format!("[tool output offloaded: {}]", display(&dir.join(&shown)))}]).to_string();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        store.prune(store.prune_candidates().await, haystack, std::future::ready(Some(String::new())), now_ms).await;
        let files = [&shown, &chained, &gone, &young, &named_media, &unnamed_media, &agents, &unnamed_agents];
        assert_eq!(files.map(|file| dir.join(file).exists()), [true, true, false, true, true, false, true, false]);
    }
    /// A prune with nothing to delete (every old sidecar named, the unnamed one young) lists the folder and reads no
    /// archive; once the unnamed one is old, the archive the transcript names is read and the unnamed one goes.
    #[tokio::test]
    async fn a_prune_with_nothing_old_and_unnamed_reads_no_archive() {
        let data = tempfile::tempdir().unwrap();
        let store = ToolResultArtifacts::new(io(), data.path(), "sess_r");
        let dir = data.path().join("tool-results/sess_r");
        std::fs::create_dir_all(&dir).unwrap();
        let name = |c: char| format!("{}.txt", c.to_string().repeat(64));
        let (archive, young) = (name('a'), name('c'));
        std::fs::write(dir.join(&archive), "older output is elsewhere").unwrap();
        std::fs::write(dir.join(&young), "new").unwrap();
        let aged = |file: &str| {
            std::fs::File::options()
                .write(true)
                .open(dir.join(file))
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(11 * 60))
                .unwrap()
        };
        aged(&archive);
        let haystack = serde_json::json!([{ "content": format!("the archive is at {}", display(&dir.join(&archive))) }]).to_string();
        let now_ms = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let reads = || ARCHIVE_READS.lock().unwrap().iter().filter(|path| path.starts_with(&dir)).count();
        let none = || std::future::ready(Some(String::new()));
        store.prune(store.prune_candidates().await, haystack.clone(), none(), now_ms()).await;
        assert_eq!((reads(), dir.join(&archive).exists(), dir.join(&young).exists()), (0, true, true));
        aged(&young);
        store.prune(store.prune_candidates().await, haystack, none(), now_ms()).await;
        assert_eq!((reads(), dir.join(&archive).exists(), dir.join(&young).exists()), (1, true, false));
    }
    /// The copies of the conversation in other sessions are read only once an old sidecar the session itself does
    /// not keep remains: none while every old one is named and the unnamed one is young. Once it is old they are
    /// read: one that cannot be read (`None`) deletes nothing, one that names it keeps it, and without either it goes.
    #[tokio::test]
    async fn the_copies_are_read_only_once_an_old_sidecar_the_session_does_not_keep_remains() {
        let data = tempfile::tempdir().unwrap();
        let store = ToolResultArtifacts::new(io(), data.path(), "sess_c");
        let dir = data.path().join("tool-results/sess_c");
        std::fs::create_dir_all(&dir).unwrap();
        let name = |c: char| format!("{}.txt", c.to_string().repeat(64));
        let (named, young) = (name('a'), name('b'));
        std::fs::write(dir.join(&named), "named output").unwrap();
        std::fs::write(dir.join(&young), "young output").unwrap();
        let aged = |file: &str| {
            std::fs::File::options()
                .write(true)
                .open(dir.join(file))
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(11 * 60))
                .unwrap()
        };
        aged(&named);
        let haystack = serde_json::json!([{ "content": format!("the result is at {}", display(&dir.join(&named))) }]).to_string();
        let now_ms = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let copies = |text: Option<String>| {
            let reads = &reads;
            async move {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                text
            }
        };
        let state = || (reads.load(std::sync::atomic::Ordering::SeqCst), dir.join(&named).exists(), dir.join(&young).exists());
        store.prune(store.prune_candidates().await, haystack.clone(), copies(Some(String::new())), now_ms()).await;
        assert_eq!(state(), (0, true, true), "nothing old is left unkept: no copy is read");
        aged(&young);
        store.prune(store.prune_candidates().await, haystack.clone(), copies(None), now_ms()).await;
        assert_eq!(state(), (1, true, true), "a copy that cannot be read deletes nothing");
        let naming = serde_json::json!([[{ "content": format!("see {young}") }]]).to_string();
        store.prune(store.prune_candidates().await, haystack.clone(), copies(Some(naming)), now_ms()).await;
        assert_eq!(state(), (2, true, true), "a copy naming it keeps it");
        store.prune(store.prune_candidates().await, haystack, copies(Some(String::new())), now_ms()).await;
        assert_eq!(state(), (3, true, false));
    }
}

/// Runs one delete of a prune while the results may still be judged as they were; `false`, without running it, when not: the
/// prune ends there.
pub type DeleteGuard = std::sync::Arc<dyn Fn(&mut dyn FnMut()) -> bool + Send + Sync>;

/// The guard of a prune whose caller holds the session itself.
pub fn unguarded() -> DeleteGuard {
    std::sync::Arc::new(|delete: &mut dyn FnMut()| {
        delete();
        true
    })
}

pub struct ToolResultArtifacts {
    io: ToolIo,
    dir: PathBuf,
    session_ok: bool,
}
impl ToolResultArtifacts {
    /// `data_dir` is the data root; `session_id` names the session whose results are stored.
    pub fn new(io: ToolIo, data_dir: &Path, session_id: &str) -> Self {
        Self { io, dir: data_dir.join("tool-results").join(safe_segment(session_id)), session_ok: !session_id.is_empty() }
    }

    fn describe(&self, content: &str) -> (PathBuf, Artifact) {
        let sha256 = hex(&Sha256::digest(content.as_bytes()));
        let path = self.dir.join(format!("{sha256}.txt"));
        let artifact = Artifact { display_path: display(&path), path: path.to_string_lossy().into_owned(), lines: split_lines(content), sha256 };
        (path, artifact)
    }
}
fn age_ms(modified: std::time::SystemTime, now_ms: u64) -> Option<u64> {
    let modified_ms = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    Some(now_ms.saturating_sub(modified_ms))
}
impl ToolResultArtifacts {
    /// `pruneOffloadSession`'s listing: the session's sidecars, by name only (one directory listing: a
    /// sidecar's age is read by `prune` once nothing the session names keeps it); none when there are none
    /// or the directory cannot be listed.
    pub async fn prune_candidates(&self) -> Vec<PathBuf> {
        self.listed(None).await
    }

    /// [`Self::prune_candidates`] of the sidecars old at `now_ms` only ([`old`]): only those can be pruned, so a listing of
    /// none spares the caller reading what the session references.
    pub async fn prune_candidates_at(&self, now_ms: u64) -> Vec<PathBuf> {
        self.listed(Some(now_ms)).await
    }

    async fn listed(&self, old_at: Option<u64>) -> Vec<PathBuf> {
        let dir = self.dir.clone();
        let Ok(job) = self.io.durability.submit(&CancellationToken::new(), move |lane| {
            let listed = listed_sidecars(lane, &dir);
            match old_at {
                Some(now_ms) => listed.into_iter().filter(|path| old(path, now_ms)).collect(),
                None => listed,
            }
        }) else {
            return Vec::new();
        };
        job.await.unwrap_or_default()
    }

    /// The rest of `pruneOffloadSession`: of `candidates`, deletes the sidecars `transcripts` (the
    /// session's message lists, serialized as `JSON.stringify` writes them) and `copies` (the stored
    /// transcripts of the copies of the conversation in other sessions, serialized) neither name by
    /// path or file name nor reach through the archives they name, and old at `now_ms`. `copies` is
    /// awaited only once an old sidecar `transcripts` does not keep remains, and its `None` (a copy
    /// that cannot be read) deletes nothing. Best-effort: an unreadable archive deletes nothing (a
    /// later prune, the next open's, finds it again). Each delete is run by `guard`.
    pub async fn prune_guarded(
        &self,
        candidates: Vec<PathBuf>,
        transcripts: String,
        copies: impl std::future::Future<Output = Option<String>> + Send,
        guard: DeleteGuard,
        now_ms: u64,
    ) {
        if candidates.is_empty() {
            return;
        }
        let dir = self.dir.clone();
        let Ok(job) = self.io.durability.submit(&CancellationToken::new(), move |lane| (unkept(lane, &dir, candidates, &transcripts, now_ms).0, transcripts))
        else {
            return;
        };
        let Ok((unkept, transcripts)) = job.await else { return };
        if unkept.is_empty() {
            return;
        }
        let Some(copies) = copies.await else { return };
        let (dir, all) = (self.dir.clone(), format!("{transcripts}{copies}"));
        let candidates = unkept.into_iter().map(|(_, path)| path).collect();
        let Ok(job) = self.io.durability.submit(&CancellationToken::new(), move |lane| prune_dir(lane, &dir, candidates, &all, &guard, now_ms)) else {
            return;
        };
        let _ = job.await;
    }
}
/// Whether the sidecar at `path` is old enough to be pruned at `now_ms` (inside a durability-lane job).
#[allow(clippy::disallowed_methods, reason = "called inside durability-lane job bodies")]
fn old(path: &Path, now_ms: u64) -> bool {
    std::fs::metadata(path).ok().and_then(|info| info.modified().ok()).and_then(|modified| age_ms(modified, now_ms)).is_some_and(|age| age >= PRUNE_MIN_AGE_MS)
}
/// Of `candidates` (this session's own sidecars only), the ones whose file name `transcripts` does not hold, and old at
/// `now_ms`, with every sidecar name it names: what only the archive walk can still keep. Reads no archive; a sidecar's age
/// only once nothing names it.
#[allow(clippy::disallowed_methods, reason = "takes the durability lane's proof: it runs inside a lane job body")]
fn unkept(_lane: &InLane<DurabilityIo>, dir: &Path, candidates: Vec<PathBuf>, transcripts: &str, now_ms: u64) -> (Vec<(String, PathBuf)>, Vec<String>) {
    let candidates =
        candidates.into_iter().filter(|path| path.parent() == Some(dir)).filter_map(|path| Some((path.file_name()?.to_string_lossy().into_owned(), path)));
    let fold = |text: &str| if cfg!(windows) { text.to_lowercase() } else { text.to_owned() };
    let haystack = fold(transcripts);
    let mut unreferenced: Vec<(String, PathBuf)> = candidates.filter(|(name, _)| !haystack.contains(&fold(name))).collect();
    let mut reachable: Vec<String> = Vec::new();
    for name in sidecar_names(&haystack) {
        if !reachable.contains(&name) {
            reachable.push(name);
        }
    }
    // Only an old sidecar can be deleted: without one, the archives are not walked.
    unreferenced.retain(|(_, path)| old(path, now_ms));
    (unreferenced, reachable)
}
#[allow(clippy::disallowed_methods, reason = "takes the durability lane's proof: it runs inside a lane job body")]
fn prune_dir(lane: &InLane<DurabilityIo>, dir: &Path, candidates: Vec<PathBuf>, transcripts: &str, guard: &DeleteGuard, now_ms: u64) {
    let (mut unreferenced, mut reachable) = unkept(lane, dir, candidates, transcripts, now_ms);
    if unreferenced.is_empty() {
        return;
    }
    let mut i = 0;
    while i < reachable.len() {
        #[cfg(test)]
        ARCHIVE_READS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(dir.join(&reachable[i]));
        // Only a text names others; an unreadable root must not destroy recovery evidence.
        let text = if reachable[i].ends_with(".txt") { std::fs::read(dir.join(&reachable[i])) } else { Ok(Vec::new()) };
        let Ok(text) = text else { return };
        let mut grew = false;
        for name in sidecar_names(&String::from_utf8_lossy(&text)) {
            if !reachable.contains(&name) {
                reachable.push(name);
                grew = true;
            }
        }
        if grew {
            unreferenced.retain(|(name, _)| !reachable.contains(name));
            if unreferenced.is_empty() {
                return;
            }
        }
        i += 1;
    }
    let _held = tool_results::hold();
    // One reused since it was listed is young: a turn holds it now.
    for (_, path) in unreferenced.into_iter().filter(|(_, path)| old(path, now_ms)) {
        // `<data>/tool-results/<session>`. The guard answers for who uses the session.
        let (root, last) = (dir.parent().unwrap_or(dir), Last { unused: true, unchanged: true, allowed: true });
        // Best-effort, as Node's `unlink(...).catch(() => {})`: a sidecar that cannot be deleted stays.
        let mut delete = || {
            if mixdog_statefile::last_check(lane, root, &path, last).is_ok() {
                let _ = std::fs::remove_file(&path);
            }
        };
        if !guard(&mut delete) {
            return;
        }
    }
}
#[async_trait]
impl ArtifactStore for ToolResultArtifacts {
    async fn persist(&self, content: &str) -> Option<Artifact> {
        if !self.session_ok {
            return None;
        }
        let (path, artifact) = self.describe(content);
        let text = content.to_owned();
        let sha = artifact.sha256.clone();
        let job = self.io.durability.submit(&CancellationToken::new(), move |lane| tool_results::keep(lane, &path, &sha, text.as_bytes()));
        job.ok()?.await.ok()?.then_some(artifact)
    }

    async fn preview(&self, content: &str) -> Option<Artifact> {
        self.session_ok.then(|| self.describe(content).1)
    }
}
