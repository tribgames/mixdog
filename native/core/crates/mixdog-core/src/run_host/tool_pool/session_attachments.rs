use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::SessionDirectory;
use mixdog_js::js_trim;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::LaneToken;
use mixdog_services::task_reports::collect::Options;
use mixdog_services::task_reports::collect::OutsideReads;
use mixdog_services::task_reports::collect::admit_named;
use mixdog_services::task_reports::collect::attachment_reference;
use mixdog_services::task_reports::collect::handoff_paths;
use mixdog_services::task_reports::collect::resolve_handoff_attachments;
use mixdog_services::task_reports::collect::session_roots;
use mixdog_store::blobs::BlobStore;
use mixdog_store::schema::bounded::Digest;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use crate::run_host::attachment_placement::ReadAccess;
use crate::run_host::recipient_media::HELD_BYTES;

/// `rt.session.messages` of the calling session: its model messages, the prompt of the turn the call runs in included
/// (Node commits the user turn to the session before the provider call, `precommitUserTurn`).
#[async_trait]
pub trait CallerMessages: Send + Sync {
    async fn messages(&self, thread: &ThreadId) -> Result<Vec<Value>, String>;
}

#[async_trait]
impl CallerMessages for SessionDirectory {
    async fn messages(&self, thread: &ThreadId) -> Result<Vec<Value>, String> {
        let held = self.model_context(thread).read().await.map_err(|error| error.to_string())?;
        Ok(held.into_iter().map(|(_, message)| message).collect())
    }
}

/// What the caller's session says of a file it names for a handoff.
#[async_trait]
pub trait CallerReads: Send + Sync {
    /// The folders the session's record names ([`session_folders`]); none for a session that is not running.
    async fn folders(&self, thread: &ThreadId) -> Vec<String>;
    /// `Ok` when the session's `read` would open `path` from `cwd` without asking anyone; `Err` is why not. `None` while the
    /// session is not running: nothing is known of its `read` yet.
    async fn read_unasked(&self, thread: &ThreadId, cwd: &Path, path: &str) -> Option<Result<(), String>>;
}

/// `sessionRoots`' candidates the session's record names after the call's own folder: its cwd, project and worktree.
pub fn session_folders(header: &Header) -> Vec<String> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_owned();
    let workspace = header.get("workspace");
    vec![
        text(header.get("cwd")),
        text(workspace.and_then(|w| w.get("projectPath"))),
        text(workspace.and_then(|w| w.get("worktreePath"))),
        text(header.get("desktopSession").and_then(|d| d.get("projectPath"))),
    ]
}

/// What resolving a call's `attachments` needs of the process.
pub struct HandoffAttachments {
    pub messages: Arc<dyn CallerMessages>,
    pub reads: Arc<dyn CallerReads>,
    pub lane: DurabilityIo,
    pub data_dir: PathBuf,
    /// `sensitive_scopes(&[home, mixdog home, data dir])`: files under them are never attached.
    pub scopes: Vec<Vec<String>>,
}

impl HandoffAttachments {
    /// [`CallerReads::read_unasked`] of the session a call runs in; one that is not running reads nothing for it.
    async fn caller_reads(&self, thread: &ThreadId, cwd: &Path, path: &str) -> Result<(), String> {
        self.reads.read_unasked(thread, cwd, path).await.unwrap_or_else(|| Err(format!("session {} is not running", thread.as_str())))
    }

    /// The calling session's folders with `cwd` first (`sessionRoots`' candidates), and for each file of `named`
    /// whether its `read` opens it unasked.
    async fn judged(&self, thread: &ThreadId, cwd: &str, named: Vec<String>) -> (Vec<String>, OutsideReads) {
        let mut candidates = vec![cwd.to_owned()];
        candidates.extend(self.reads.folders(thread).await);
        let mut outside = OutsideReads::new();
        for path in named {
            let verdict = self.caller_reads(thread, Path::new(cwd), &path).await;
            outside.insert(path, verdict);
        }
        (candidates, outside)
    }

    /// `resolveHandoffAttachments(refs, { messages, roots: sessionRoots(session, callerCwd), cwd: callerCwd, surface })
    /// .parts` for the calling session; a named file outside its folders is read only where the session's `read` opens
    /// it unasked. A file read here is not stored yet: its part holds its bytes ([`HELD_BYTES`]) until the recipient is known
    /// to take it (`RecipientCheck::admit`). `Err` is the text Node throws.
    pub async fn resolve(&self, thread: &ThreadId, refs: &Value, cwd: &str, surface: &str) -> Result<Vec<Value>, String> {
        if refs.is_null() {
            return Ok(Vec::new());
        }
        let messages = Value::Array(self.messages.messages(thread).await?);
        let (candidates, outside) = self.judged(thread, cwd, handoff_paths(refs, &messages)).await;
        let (data_dir, scopes, cwd, refs, surface) = (self.data_dir.clone(), self.scopes.clone(), cwd.to_owned(), refs.clone(), surface.to_owned());
        self.lane
            .submit(&CancellationToken::new(), move |lane| {
                let options = Options { cwd, roots: session_roots(&candidates), scopes };
                let blobs = BlobStore::new(&data_dir);
                // `readAttachmentBuffer(id).length`: the stored bytes, verified against their address.
                let stored_len = |id: &str| blobs.read(lane, &Digest::try_from(format!("sha256:{id}")).ok()?).ok().map(|bytes| bytes.len() as u64);
                let held: RefCell<HashMap<String, String>> = RefCell::default();
                let hold = |bytes: &[u8]| {
                    let reference = attachment_reference(bytes)?;
                    held.borrow_mut().insert(reference.clone(), STANDARD.encode(bytes));
                    Ok(reference)
                };
                let mut parts = resolve_handoff_attachments(lane, &refs, &messages, &options, &outside, &surface, &stored_len, &hold)?.parts;
                for part in parts.iter_mut().filter_map(Value::as_object_mut) {
                    if let Some(data) = part.get("attachmentRef").and_then(Value::as_str).and_then(|id| held.borrow().get(id).cloned()) {
                        part.insert(HELD_BYTES.into(), Value::String(data));
                    }
                }
                Ok(parts)
            })
            .map_err(|error| format!("{error:?}"))?
            .await
            .map_err(|error| format!("{error:?}"))?
    }

    /// Where the calling session's file `raw`, named from `cwd` as `what`, is read ([`admit_named`] against its folders).
    /// `cwd` only places a relative name: it can be a folder the caller asked a worker to run in, so the name is made the
    /// one path the session's `read` would read, and that path is judged and admitted from the session's own folder alone.
    pub async fn named_file(&self, thread: &ThreadId, cwd: &str, raw: &str, what: &str) -> Result<PathBuf, String> {
        let candidates = self.reads.folders(thread).await;
        let value = js_trim(raw);
        // `read` expands only these forms to the home folder; any other name, `~draft.md` included, is relative.
        let home = value == "~" || value.starts_with("~/") || value.starts_with("~\\");
        let path = if home { value.to_owned() } else { Path::new(cwd).join(value).to_string_lossy().into_owned() };
        let own = candidates.first().cloned().unwrap_or_default();
        let verdict = self.caller_reads(thread, Path::new(&own), &path).await;
        let outside = OutsideReads::from([(path.clone(), verdict)]);
        let (scopes, what) = (self.scopes.clone(), what.to_owned());
        self.lane
            .submit(&CancellationToken::new(), move |_| admit_named(&path, &Options { cwd: own, roots: session_roots(&candidates), scopes }, &outside, &what))
            .map_err(|error| format!("{error:?}"))?
            .await
            .map_err(|error| format!("{error:?}"))?
    }
}

/// The resolver, bound once the session directory exists (after the tool pool is built). Unbound, a call's `attachments`
/// are refused as unavailable.
#[derive(Default)]
pub struct LateAttachments(OnceLock<Arc<HandoffAttachments>>);

impl LateAttachments {
    pub fn bind(&self, attachments: Arc<HandoffAttachments>) -> Result<(), &'static str> {
        self.0.set(attachments).map_err(|_| "handoff attachments")
    }

    pub fn get(&self) -> Option<&Arc<HandoffAttachments>> {
        self.0.get()
    }
}

/// A session reads an attachment by its path where its own `read` opens it unasked; nothing is known before the binding, or
/// of a session that is not running.
#[async_trait]
impl ReadAccess for LateAttachments {
    async fn may_read(&self, thread: &ThreadId, path: &str) -> Option<bool> {
        let attachments = self.get()?;
        let own = attachments.reads.folders(thread).await.into_iter().find(|folder| !folder.is_empty()).unwrap_or_default();
        Some(attachments.reads.read_unasked(thread, Path::new(&own), path).await?.is_ok())
    }
}

impl crate::run_host::late::Bound for LateAttachments {
    fn cell(&self) -> &'static str {
        "handoff attachments"
    }

    fn is_bound(&self) -> bool {
        self.0.get().is_some()
    }
}

#[cfg(test)]
mod tests {
    use mixdog_services::task_reports::collect::store_attachment;
    use serde_json::json;

    use super::*;

    /// A conversation held in memory.
    struct Held(Vec<Value>);

    #[async_trait]
    impl CallerMessages for Held {
        async fn messages(&self, _: &ThreadId) -> Result<Vec<Value>, String> {
            Ok(self.0.clone())
        }
    }

    /// A project folder with two files and a folder beside it, written on the lane; the paths are the real ones.
    async fn tree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let base = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let (root, other) = (base.join("proj"), base.join("other"));
        let (a, b) = (root.clone(), other.clone());
        let lane = mixdog_rt::testing::tokens().durability_io;
        let job = lane
            .submit(&CancellationToken::new(), move |lane| {
                mixdog_statefile::create_private_dir_all(lane, &a).unwrap();
                mixdog_statefile::create_private_dir_all(lane, &b).unwrap();
                mixdog_statefile::append_file(lane, &a.join("notes.md"), b"# notes\nhello\n").unwrap();
                mixdog_statefile::append_file(lane, &a.join("shot.png"), PNG).unwrap();
                mixdog_statefile::append_file(lane, &b.join("outside.md"), b"outside\n").unwrap();
                mixdog_statefile::append_file(lane, &b.join(".npmrc"), b"//registry/:_authToken=x\n").unwrap();
                mixdog_statefile::append_file(lane, &a.join(".npmrc"), b"//registry/:_authToken=x\n").unwrap();
                mixdog_statefile::create_private_dir_all(lane, &a.join("~")).unwrap();
                mixdog_statefile::append_file(lane, &a.join("~").join(TILDE_NOTE), b"not the home folder's\n").unwrap();
            })
            .unwrap();
        job.await.unwrap();
        (dir, root, other)
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

    /// A file the project holds under a folder named `~`; the home folder holds none of that name.
    const TILDE_NOTE: &str = "mixdog-handoff-tilde-3f9c.md";

    /// The calling session as `CallerReads` sees it: the folders its record names, and how its `read` answers a file
    /// outside them.
    struct Reads {
        folders: Vec<String>,
        verdict: Result<(), String>,
    }

    #[async_trait]
    impl CallerReads for Reads {
        async fn folders(&self, _: &ThreadId) -> Vec<String> {
            self.folders.clone()
        }

        async fn read_unasked(&self, _: &ThreadId, _: &Path, _: &str) -> Option<Result<(), String>> {
            Some(self.verdict.clone())
        }
    }

    /// A session whose `read` runs without asking (an ordinary or full-access session).
    fn free() -> Reads {
        Reads { folders: Vec::new(), verdict: Ok(()) }
    }

    /// A session whose `read` a hook asks about first.
    fn asking(folders: Vec<String>) -> Reads {
        Reads { folders, verdict: Err("Error: tool \"read\" denied: it asks before it runs (approval requested by hook)".to_owned()) }
    }

    fn resolver(data_dir: PathBuf, messages: Vec<Value>) -> HandoffAttachments {
        resolver_with(data_dir, messages, free())
    }

    fn resolver_with(data_dir: PathBuf, messages: Vec<Value>, reads: Reads) -> HandoffAttachments {
        HandoffAttachments {
            messages: Arc::new(Held(messages)),
            reads: Arc::new(reads),
            lane: mixdog_rt::testing::tokens().durability_io,
            data_dir,
            scopes: Vec::new(),
        }
    }

    /// A file of the caller's folder comes back as the reference part Node's `referencePart` builds, holding its bytes; it is
    /// stored only once the recipient is known to take it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_in_the_callers_folder_becomes_a_reference_part_that_holds_its_bytes() {
        let (dir, root, _) = tree().await;
        let data = dir.path().join("data");
        let attachments = resolver(data.clone(), Vec::new());
        let cwd = root.to_string_lossy().into_owned();
        let parts = attachments.resolve(&ThreadId::from("sess_a"), &json!(["notes.md", "shot.png"]), &cwd, "session").await.unwrap();
        let notes = mixdog_store::blobs::digest_of(b"# notes\nhello\n").as_str().trim_start_matches("sha256:").to_owned();
        let shot = mixdog_store::blobs::digest_of(PNG).as_str().trim_start_matches("sha256:").to_owned();
        let at = |name: &str| root.join(name).to_string_lossy().into_owned();
        assert_eq!(
            parts,
            vec![
                json!({ "type": "text", "textKind": "file", "attachmentRef": notes, "sizeBytes": 14, "mimeType": "text/markdown", "filename": "notes.md", "sourcePath": at("notes.md"), "data": STANDARD.encode(b"# notes\nhello\n") }),
                json!({ "type": "image", "attachmentRef": shot, "sizeBytes": 8, "mimeType": "image/png", "filename": "shot.png", "sourcePath": at("shot.png"), "data": STANDARD.encode(PNG) }),
            ]
        );
        assert!(!data.join(mixdog_store::schema::blob::BLOB_DIR).exists(), "nothing is stored");
        // What the forwarded prompt carries (`handoffContent`): the text, then the references alone.
        let content = mixdog_agent::agent_tool::flow::handoff::handoff_content("look", &parts);
        assert_eq!(content[0], json!({ "type": "text", "text": "look" }));
        let mut references = parts;
        for part in &mut references {
            part.as_object_mut().unwrap().shift_remove(HELD_BYTES);
        }
        assert_eq!(content.as_array().unwrap()[1..], references[..]);
    }

    /// Where the session's `read` runs unasked, a file beside its folders is attached; where it would ask first, that
    /// file is refused with the reason while a file of its folders is attached as before. A network share `read`
    /// refuses and a credential file are refused either way.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_outside_the_folders_is_attached_only_where_read_runs_unasked() {
        let (dir, root, other) = tree().await;
        let cwd = root.to_string_lossy().into_owned();
        let thread = ThreadId::from("sess_a");
        let outside = other.join("outside.md").to_string_lossy().into_owned();
        let free = resolver(dir.path().join("data"), Vec::new());
        assert_eq!(free.resolve(&thread, &json!([outside]), &cwd, "agent").await.unwrap()[0]["filename"], "outside.md");
        let asks = resolver_with(dir.path().join("data"), Vec::new(), asking(Vec::new()));
        assert_eq!(
            asks.resolve(&thread, &json!([outside]), &cwd, "agent").await,
            Err(format!(
                "agent: attachment \"{outside}\" is outside this session's folders, and this session's `read` does not open it without asking: tool \"read\" denied: it asks before it runs (approval requested by hook)"
            ))
        );
        assert_eq!(asks.resolve(&thread, &json!(["notes.md"]), &cwd, "agent").await.unwrap()[0]["filename"], "notes.md");
        let recorded = resolver_with(dir.path().join("data"), Vec::new(), asking(vec![other.to_string_lossy().into_owned()]));
        assert_eq!(recorded.resolve(&thread, &json!([outside]), &cwd, "agent").await.unwrap()[0]["filename"], "outside.md", "a folder the record names");
        let share = "//host/share/notes.md";
        for attachments in [&free, &asks] {
            let refused = attachments.resolve(&thread, &json!([share]), &cwd, "agent").await.unwrap_err();
            assert!(refused.starts_with(&format!("agent: attachment \"{share}\" cannot be read in this session: ")) && refused.contains("UNC"), "{refused}");
            assert_eq!(
                attachments.resolve(&thread, &json!([".npmrc"]), &cwd, "agent").await,
                Err("agent: attachment \".npmrc\" can hold credentials or secrets and is never attached".to_owned())
            );
        }
        let secret = other.join(".npmrc").to_string_lossy().into_owned();
        assert_eq!(
            free.resolve(&thread, &json!([secret]), &cwd, "agent").await,
            Err(format!("agent: attachment \"{secret}\" can hold credentials or secrets and is never attached"))
        );
    }

    /// An attached file goes by its path only to a session whose `read` opens it unasked, once that can be told.
    #[tokio::test]
    async fn an_attachments_path_is_told_only_where_read_runs_unasked() {
        let thread = ThreadId::from("sess_a");
        let late = LateAttachments::default();
        assert_eq!(late.may_read(&thread, "/d/files/a.log").await, None, "before anything is bound");
        for (reads, may) in [(free(), true), (asking(vec!["/proj".to_owned()]), false)] {
            let late = LateAttachments::default();
            late.bind(Arc::new(resolver_with(PathBuf::from("/d"), Vec::new(), reads))).unwrap();
            assert_eq!(late.may_read(&thread, "/d/files/a.log").await, Some(may));
        }
    }

    /// A session's `read` that remembers what it was asked about, and from where.
    struct Recorded {
        reads: Reads,
        asked: std::sync::Mutex<Vec<(PathBuf, String)>>,
    }

    #[async_trait]
    impl CallerReads for Recorded {
        async fn folders(&self, thread: &ThreadId) -> Vec<String> {
            self.reads.folders(thread).await
        }

        async fn read_unasked(&self, thread: &ThreadId, cwd: &Path, path: &str) -> Option<Result<(), String>> {
            self.asked.lock().unwrap().push((cwd.to_path_buf(), path.to_owned()));
            self.reads.read_unasked(thread, cwd, path).await
        }
    }

    /// A file named for a worker from a folder the caller asked it to run in is bounded by the caller's own folders: that
    /// folder grants nothing. Outside them the caller's `read`, run from the caller's own folder, judges the file by its
    /// full path: where it asks first the file is refused, where it runs unasked the file is read.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_folder_a_worker_is_sent_to_grants_nothing_to_a_named_file() {
        let (dir, root, other) = tree().await;
        let thread = ThreadId::from("sess_a");
        let worker = other.to_string_lossy().into_owned();
        let outside = other.join("outside.md");
        let own = root.to_string_lossy().into_owned();
        let caller = |reads: Reads| Arc::new(Recorded { reads, asked: std::sync::Mutex::default() });
        let handoff = |reads: Arc<Recorded>| HandoffAttachments {
            messages: Arc::new(Held(Vec::new())),
            reads,
            lane: mixdog_rt::testing::tokens().durability_io,
            data_dir: dir.path().join("data"),
            scopes: Vec::new(),
        };
        let asks = caller(asking(vec![own.clone()]));
        let attachments = handoff(asks.clone());
        let full = outside.to_string_lossy().into_owned();
        for named in [full.clone(), "outside.md".to_owned()] {
            assert_eq!(
                attachments.named_file(&thread, &worker, &named, "file").await,
                Err(format!(
                    "file \"{full}\" is outside this session's folders, and this session's `read` does not open it without asking: tool \"read\" denied: it asks before it runs (approval requested by hook)"
                ))
            );
        }
        assert_eq!(*asks.asked.lock().unwrap(), [(root.clone(), full.clone()), (root.clone(), full)], "judged from the caller's folder by its full path");
        assert_eq!(attachments.named_file(&thread, &worker, &root.join("notes.md").to_string_lossy(), "file").await, Ok(root.join("notes.md")));

        let free = handoff(caller(Reads { folders: vec![own], verdict: Ok(()) }));
        assert_eq!(free.named_file(&thread, &worker, "outside.md", "file").await, Ok(outside), "a session whose `read` runs unasked reads it");
    }

    /// The resolver of a caller whose folder is `own` and whose `read` runs unasked, remembering what that `read` was
    /// asked about.
    fn free_caller(own: &Path, data_dir: PathBuf) -> (HandoffAttachments, Arc<Recorded>) {
        let reads = Arc::new(Recorded { reads: Reads { folders: vec![own.to_string_lossy().into_owned()], verdict: Ok(()) }, asked: Default::default() });
        let attachments = HandoffAttachments {
            messages: Arc::new(Held(Vec::new())),
            reads: reads.clone(),
            lane: mixdog_rt::testing::tokens().durability_io,
            data_dir,
            scopes: Vec::new(),
        };
        (attachments, reads)
    }

    /// A worker sent to a network share takes no file of it from a local caller: the share is refused as the caller's
    /// own `read` refuses it, by name or relative to that folder, before anything is contacted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_worker_on_a_network_share_gets_no_brief_the_callers_read_refuses() {
        let (dir, root, _) = tree().await;
        let (attachments, _) = free_caller(&root, dir.path().join("data"));
        let share = "//127.0.0.1/mixdog-absent-share/proj";
        for named in [format!("{share}/brief.md"), "brief.md".to_owned()] {
            let refused = attachments.named_file(&ThreadId::from("sess_a"), share, &named, "file").await.unwrap_err();
            assert!(refused.starts_with("file \"") && refused.contains("cannot be read in this session: ") && refused.contains("UNC"), "{named}: {refused}");
        }
    }

    /// A name that only starts with `~` is relative, as `read` takes it: the path the caller's `read` is asked about is the
    /// worker folder's file that is then read, never the bare name.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_name_starting_with_a_tilde_is_judged_as_the_path_that_is_read() {
        let (dir, root, other) = tree().await;
        let (attachments, reads) = free_caller(&root, dir.path().join("data"));
        let read = attachments.named_file(&ThreadId::from("sess_a"), &other.to_string_lossy(), "~draft.md", "file").await.expect("admitted");
        assert_eq!(read, other.join("~draft.md"));
        assert_eq!(*reads.asked.lock().unwrap(), [(root, read.to_string_lossy().into_owned())]);
    }

    /// `~/` names the home folder, as it does to `read`: a file the project keeps under a folder named `~` is not it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tilde_names_the_home_folder() {
        let (dir, root, _) = tree().await;
        let attachments = resolver(dir.path().join("data"), Vec::new());
        let named = format!("~/{TILDE_NOTE}");
        assert_eq!(
            attachments.resolve(&ThreadId::from("sess_a"), &json!([named]), &root.to_string_lossy(), "agent").await,
            Err(format!("agent: attachment \"{named}\" does not exist"))
        );
    }

    /// An attachment the conversation shows is forwarded by its id or its name without reading any file; an id the
    /// conversation does not show, and `attachments` of the wrong shape, are refused in Node's words.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_attachment_the_conversation_shows_is_forwarded_by_id_or_name() {
        let (dir, root, _) = tree().await;
        let data = dir.path().join("data");
        let cwd = root.to_string_lossy().into_owned();
        let thread = ThreadId::from("sess_a");
        // The user's upload is in the store, as the prompt intake left it.
        let lane = mixdog_rt::testing::tokens().durability_io;
        let at = data.clone();
        let id = lane
            .submit(&CancellationToken::new(), move |lane| store_attachment(&BlobStore::new(&at), lane, b"uploaded bytes"))
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        let upload = json!({
            "role": "user",
            "content": [{ "type": "text", "text": "see" }],
            "meta": { "transcript": { "attachments": [{ "id": id, "attachmentRef": id, "kind": "image", "name": "photo.png", "mimeType": "image/png", "size": 14 }] } },
        });
        let attachments = resolver(data.clone(), vec![upload]);
        let part = json!({ "type": "image", "attachmentRef": id, "sizeBytes": 14, "mimeType": "image/png", "filename": "photo.png" });
        assert_eq!(attachments.resolve(&thread, &json!([id]), &cwd, "session").await.unwrap(), vec![part.clone()]);
        assert_eq!(attachments.resolve(&thread, &json!(["photo.png"]), &cwd, "session").await.unwrap(), vec![part]);
        assert_eq!(attachments.resolve(&thread, &Value::Null, &cwd, "session").await.unwrap(), Vec::<Value>::new());
        let unknown = "f".repeat(64);
        assert_eq!(
            attachments.resolve(&thread, &json!([unknown]), &cwd, "session").await,
            Err(format!("session: attachment {unknown} is not in this conversation"))
        );
        assert_eq!(
            attachments.resolve(&thread, &json!("photo.png"), &cwd, "agent").await,
            Err("agent: attachments must be a list of attachment ids or file paths".to_owned())
        );
        // Another conversation does not show it.
        let elsewhere = resolver(data, Vec::new());
        assert_eq!(elsewhere.resolve(&thread, &json!([id]), &cwd, "session").await, Err(format!("session: attachment {id} is not in this conversation")));
    }
}
