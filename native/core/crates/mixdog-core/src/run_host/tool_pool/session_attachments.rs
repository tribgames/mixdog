use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::SessionDirectory;
use mixdog_js::js_trim;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::LaneToken;
use mixdog_services::task_reports::collect::Options;
use mixdog_services::task_reports::collect::OutsideReads;
use mixdog_services::task_reports::collect::admit_named;
use mixdog_services::task_reports::collect::handoff_paths;
use mixdog_services::task_reports::collect::resolve_handoff_attachments;
use mixdog_services::task_reports::collect::session_roots;
use mixdog_services::task_reports::collect::store_attachment;
use mixdog_store::blobs::BlobStore;
use mixdog_store::schema::bounded::Digest;
use mixdog_store::schema::record::Header;
use serde_json::Value;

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
    /// `Ok` when the session's `read` would open `path` from `cwd` without asking anyone; `Err` is why not.
    async fn read_unasked(&self, thread: &ThreadId, cwd: &Path, path: &str) -> Result<(), String>;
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
    /// The calling session's folders with `cwd` first (`sessionRoots`' candidates), and for each file of `named`
    /// whether its `read` opens it unasked.
    async fn judged(&self, thread: &ThreadId, cwd: &str, named: Vec<String>) -> (Vec<String>, OutsideReads) {
        let mut candidates = vec![cwd.to_owned()];
        candidates.extend(self.reads.folders(thread).await);
        let mut outside = OutsideReads::new();
        for path in named {
            let verdict = self.reads.read_unasked(thread, Path::new(cwd), &path).await;
            outside.insert(path, verdict);
        }
        (candidates, outside)
    }

    /// `resolveHandoffAttachments(refs, { messages, roots: sessionRoots(session, callerCwd), cwd: callerCwd, surface })
    /// .parts` for the calling session; a named file outside its folders is read only where the session's `read` opens
    /// it unasked. `Err` is the text Node throws.
    pub async fn resolve(&self, thread: &ThreadId, refs: &Value, cwd: &str, surface: &str) -> Result<Vec<Value>, String> {
        if refs.is_null() {
            return Ok(Vec::new());
        }
        let messages = Value::Array(self.messages.messages(thread).await?);
        let (candidates, outside) = self.judged(thread, cwd, handoff_paths(refs, &messages)).await;
        let (data_dir, scopes, cwd, refs, surface) = (self.data_dir.clone(), self.scopes.clone(), cwd.to_owned(), refs.clone(), surface.to_owned());
        let found = self
            .lane
            .submit(&CancellationToken::new(), move |lane| {
                let options = Options { cwd, roots: session_roots(&candidates), scopes };
                let blobs = BlobStore::new(&data_dir);
                // `readAttachmentBuffer(id).length`: the stored bytes, verified against their address.
                let stored_len = |id: &str| blobs.read(lane, &Digest::try_from(format!("sha256:{id}")).ok()?).ok().map(|bytes| bytes.len() as u64);
                resolve_handoff_attachments(lane, &refs, &messages, &options, &outside, &surface, &stored_len, &|bytes| store_attachment(&blobs, lane, bytes))
            })
            .map_err(|error| format!("{error:?}"))?
            .await
            .map_err(|error| format!("{error:?}"))??;
        Ok(found.parts)
    }

    /// Where the calling session's file `raw`, named from `cwd` as `what`, is read ([`admit_named`] against its folders).
    pub async fn named_file(&self, thread: &ThreadId, cwd: &str, raw: &str, what: &str) -> Result<PathBuf, String> {
        let (candidates, outside) = self.judged(thread, cwd, vec![js_trim(raw).to_owned()]).await;
        let (scopes, cwd, raw, what) = (self.scopes.clone(), cwd.to_owned(), raw.to_owned(), what.to_owned());
        self.lane
            .submit(&CancellationToken::new(), move |_| admit_named(&raw, &Options { cwd, roots: session_roots(&candidates), scopes }, &outside, &what))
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
                mixdog_statefile::append_file(lane, &a.join("shot.png"), &[0x89, b'P', b'N', b'G']).unwrap();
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

        async fn read_unasked(&self, _: &ThreadId, _: &Path, _: &str) -> Result<(), String> {
            self.verdict.clone()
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

    /// A file of the caller's folder is stored and comes back as the reference part Node's `referencePart` builds; the
    /// stored bytes are the file's, under their content address in the attachment store.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_in_the_callers_folder_becomes_a_stored_reference_part() {
        let (dir, root, _) = tree().await;
        let data = dir.path().join("data");
        let attachments = resolver(data.clone(), Vec::new());
        let cwd = root.to_string_lossy().into_owned();
        let parts = attachments.resolve(&ThreadId::from("sess_a"), &json!(["notes.md", "shot.png"]), &cwd, "session").await.unwrap();
        let notes = mixdog_store::blobs::digest_of(b"# notes\nhello\n").as_str().trim_start_matches("sha256:").to_owned();
        let shot = mixdog_store::blobs::digest_of(&[0x89, b'P', b'N', b'G']).as_str().trim_start_matches("sha256:").to_owned();
        assert_eq!(
            parts,
            vec![
                json!({ "type": "text", "textKind": "file", "attachmentRef": notes, "sizeBytes": 14, "mimeType": "text/markdown", "filename": "notes.md" }),
                json!({ "type": "image", "attachmentRef": shot, "sizeBytes": 4, "mimeType": "image/png", "filename": "shot.png" }),
            ]
        );
        let stored = data.join(mixdog_store::schema::blob::BLOB_DIR).join(&notes[..2]).join(&notes);
        assert_eq!(mixdog_statefile::read_content(&stored).unwrap().unwrap(), b"# notes\nhello\n");
        // What the forwarded prompt carries (`handoffContent`): the text, then the parts as they are.
        let content = mixdog_agent::agent_tool::flow::handoff::handoff_content("look", &parts);
        assert_eq!(content[0], json!({ "type": "text", "text": "look" }));
        assert_eq!(content.as_array().unwrap()[1..], parts[..]);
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
