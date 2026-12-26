//! The paths and working copies of a session: `fullPath`, `defaultOutput`, `defaultRenderOutput`, `assertDocumentOutput`,
//! `editableTarget` and `materializeWorkingCopy` of `core/office-sessions.mjs`.
//!
//! The user's own document is never written in place. A session that edits works on `<name>.mixdog-edit.<ext>` beside the
//! source (or on the `output` the caller named); a session that only reads opens the source itself and takes the working
//! copy when the first edit comes. What an earlier copy holds is kept: a new one takes the next free name
//! (`<name>.mixdog-edit-2.<ext>`), and at a named `output` the earlier copy is set aside. Which files are copies, of which source and in
//! which order they were edited is read from the records Mixdog keeps, never from a name or a file time: a file that does not hold what
//! Mixdog last wrote there is the person's own. The copy a session made under a name nobody asked for goes once the same document stands
//! at an output the caller named: at that save when both hold the same bytes and no application has the copy open, else when the session
//! closes. An edit made since, another session on the copy, or a change by anyone else keeps it.
//!
//! `readComSavedCopy` (the live Office document saved to a copy and read as a package) lives in the snapshot module, where the
//! snapshot of a protected sheet needs it; it is re-exported here so open, create and the snapshot use one.

use std::cell::LazyCell;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use mixdog_fsio::{ReadProof, WriteProof};
use mixdog_js::{js_to_lowercase, nodepath};
use mixdog_office_base::formats::EDIT_SUFFIX;
use mixdog_office_base::values::sha256;
use mixdog_office_base::write_note::WriteNote;
use mixdog_office_design::library::Environment;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::registry::{Registry, document_session_key, lock};
use super::{Delivered, SessionHandle};

pub use crate::snapshot::read_com_saved_copy;

/// The file name of a path and the folder it is in (`basename` and `dirname`).
fn split(path: &str) -> (String, String) {
    let location = Path::new(path);
    let name = location.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = location.parent().map(|parent| parent.to_string_lossy().into_owned()).filter(|folder| !folder.is_empty()).unwrap_or_else(|| ".".to_owned());
    (folder, name)
}

/// `path.extname(name)` of a file name: from the last dot, none when the dot starts the name.
fn extension_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[dot..],
        _ => "",
    }
}

/// `join(folder, name)`.
pub(crate) fn join(folder: &str, name: &str) -> String {
    Path::new(folder).join(name).to_string_lossy().into_owned()
}

/// `dirname(path)`.
pub(crate) fn dirname(path: &str) -> String {
    split(path).0
}

/// `basename(path, extname(path))`.
pub(crate) fn stem(path: &str) -> String {
    let name = split(path).1;
    let extension = extension_of(&name).len();
    name[..name.len() - extension].to_owned()
}

/// `defaultOutput(source)`: `<name>.mixdog-edit.<ext>` beside the source.
pub fn default_output(source: &str) -> String {
    suffixed(source, EDIT_SUFFIX)
}

/// `path` with `suffix` before its extension.
fn suffixed(path: &str, suffix: &str) -> String {
    let (folder, name) = split(path);
    let extension = extension_of(&name);
    join(&folder, &format!("{}{suffix}{extension}", &name[..name.len() - extension.len()]))
}

/// The working copy a session on `source` takes: the first of its names that no session holds and where no file is, or a
/// copy of Mixdog's that holds what `source` does. With `join_session`, a name an open session on the same source holds is the
/// answer, for that session to be joined.
fn free_copy<P: ReadProof>(proof: &P, env: &Environment, registry: &Registry, data_dir: &Path, source: &str, join_session: bool) -> String {
    let copies = copies_of(proof, env, data_dir, source);
    let document = LazyCell::new(|| hash_of(proof, source));
    let same = |target: &str| copies.iter().any(|copy| copy.is_at(env, target) && document.as_ref() == Some(&copy.hash) && copy.is_held(proof));
    let mut target = default_output(source);
    for number in 2.. {
        let holder = registry.for_document(env, &target).map(|held| lock(&held).source.clone());
        let taken = match holder {
            Some(of) => !(join_session && document_session_key(env, &of) == document_session_key(env, source)),
            None => exists(proof, &target) && !same(&target),
        };
        if !taken {
            break;
        }
        target = suffixed(source, &format!("{EDIT_SUFFIX}-{number}"));
    }
    target
}

/// The folder of the data directory with a list for each document of the copies made of it, the one edited last at the end.
const COPY_RECORDS: &str = "office-copies";

/// Held while a list is read and written back.
static RECORDING: Mutex<()> = Mutex::new(());

/// A file Mixdog made as a copy of a document.
#[derive(Serialize, Deserialize)]
struct CopyRecord {
    path: String,
    /// The hash of what was copied.
    from: String,
    /// The hash of what Mixdog last wrote there.
    hash: String,
}

impl CopyRecord {
    fn is_at(&self, env: &Environment, target: &str) -> bool {
        document_session_key(env, &self.path) == document_session_key(env, target)
    }

    /// Whether the file still holds what Mixdog last wrote there; else it is the person's.
    fn is_held<P: ReadProof>(&self, proof: &P) -> bool {
        hash_of(proof, &self.path).as_ref() == Some(&self.hash)
    }
}

fn hash_of<P: ReadProof>(proof: &P, path: &str) -> Option<String> {
    mixdog_fsio::read(proof, path).ok().map(sha256)
}

fn copies_file(env: &Environment, data_dir: &Path, source: &str) -> PathBuf {
    data_dir.join(COPY_RECORDS).join(sha256(document_session_key(env, source)))
}

fn copies_of<P: ReadProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str) -> Vec<CopyRecord> {
    let text = mixdog_fsio::read(proof, copies_file(env, data_dir, source)).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

/// Not recorded, a copy is taken for a file of the person's, so nothing is lost.
fn change_copies<P: WriteProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str, change: impl FnOnce(&mut Vec<CopyRecord>)) {
    let _recording = RECORDING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut copies = copies_of(proof, env, data_dir, source);
    change(&mut copies);
    let _ = mixdog_fsio::create_dir_all(proof, data_dir.join(COPY_RECORDS))
        .and_then(|()| mixdog_fsio::write(proof, copies_file(env, data_dir, source), json!(copies).to_string()));
}

/// Records that the file at `target` is a copy of `source` Mixdog just made; copies that are gone leave the list.
pub(crate) fn remember_copy<P: WriteProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str, target: &str) {
    if let Some(hash) = hash_of(proof, target) {
        change_copies(proof, env, data_dir, source, |copies| {
            copies.retain(|copy| !copy.is_at(env, target) && exists(proof, &copy.path));
            copies.push(CopyRecord { path: target.to_owned(), from: hash.clone(), hash });
        });
    }
}

/// Records what was just written to the session's working copy, when something was (`wrote_document`).
pub(crate) fn remember_edit<P: WriteProof>(proof: &P, env: &Environment, handle: &SessionHandle) {
    let (source, target, data_dir) = {
        let mut session = lock(handle);
        if !std::mem::take(&mut session.wrote_document) || !session.has_working_copy() {
            return;
        }
        (session.source.clone(), session.target.clone(), session.data_dir.clone())
    };
    if !copies_of(proof, env, &data_dir, &source).iter().any(|copy| copy.is_at(env, &target)) {
        return;
    }
    let Some(hash) = hash_of(proof, &target) else { return };
    change_copies(proof, env, &data_dir, &source, |copies| {
        if let Some(at) = copies.iter().position(|copy| copy.is_at(env, &target) && copy.hash != hash) {
            let copy = copies.remove(at);
            copies.push(CopyRecord { hash, ..copy });
        }
    });
}

/// Takes from the session the right to delete its working copy when the file no longer holds what Mixdog last wrote there. Called before
/// a call writes: after that the change is part of what Mixdog wrote.
pub(crate) fn notice_foreign_change<P: ReadProof>(proof: &P, env: &Environment, handle: &SessionHandle) {
    let (source, target, data_dir) = {
        let session = lock(handle);
        if !session.working_copy_created {
            return;
        }
        (session.source.clone(), session.target.clone(), session.data_dir.clone())
    };
    // A copy an application keeps from being read says nothing.
    let Some(hash) = hash_of(proof, &target) else { return };
    if !copies_of(proof, env, &data_dir, &source).iter().any(|copy| copy.is_at(env, &target) && copy.hash == hash) {
        lock(handle).working_copy_created = false;
    }
}

/// Deletes the copy a session that ended without an edit had made, while it still holds what Mixdog wrote there. Answers whether it did.
pub(crate) fn remove_unedited_copy<P: WriteProof>(proof: &P, env: &Environment, handle: &SessionHandle) -> bool {
    let (source, target, data_dir) = {
        let session = lock(handle);
        if session.created || !session.working_copy_created || session.snapshot_version > 0 || !session.has_working_copy() {
            return false;
        }
        (session.source.clone(), session.target.clone(), session.data_dir.clone())
    };
    let ours = copies_of(proof, env, &data_dir, &source).iter().any(|copy| copy.is_at(env, &target) && copy.is_held(proof));
    ours && mixdog_fsio::remove_file(proof, &target).is_ok()
}

/// Notes that the session's document as it is now was saved as `output`. Where that file holds what the working copy does, the copy
/// goes and the session reads `output` from here on; a Microsoft Office document is open on its copy and keeps it until the close.
pub(crate) fn settle_on_output<P: WriteProof>(
    proof: &P,
    note: &dyn WriteNote,
    env: &Environment,
    registry: &Registry,
    handle: &SessionHandle,
    output: &str,
) -> bool {
    notice_foreign_change(proof, env, handle);
    let (target, microsoft_office) = {
        let mut session = lock(handle);
        session.delivered = None;
        if !session.working_copy_created {
            return false;
        }
        (session.target.clone(), session.is_microsoft_office())
    };
    let (Some(hash), Some(copy_hash)) = (hash_of(proof, output), hash_of(proof, &target)) else { return false };
    let same_bytes = hash == copy_hash;
    {
        let mut session = lock(handle);
        session.delivered = Some(Delivered { version: session.snapshot_version, output: output.to_owned(), hash, copy_hash });
    }
    if microsoft_office || !same_bytes || registry.in_use_elsewhere(env, handle, output) {
        return false;
    }
    note.note_write(Path::new(&target));
    if remove_delivered_copy(proof, env, registry, handle).is_none() {
        return false;
    }
    registry.retarget(env, handle, output.to_owned());
    let mut session = lock(handle);
    session.reads_source = true;
    session.working_copy_created = false;
    session.caches.snapshot = None;
    session.caches.preview_export_key = None;
    // The pages drawn of the copy are the output's: a review of them stays good.
    let caches = &mut session.caches;
    for drawn in [&mut caches.render, &mut caches.page_render].into_iter().flatten() {
        drawn["target"] = json!(output);
    }
    true
}

/// Deletes the working copy nobody asked for while it still holds what was saved at an output the caller named, and that output does
/// too. Answers that output.
pub(crate) fn remove_delivered_copy<P: WriteProof>(proof: &P, env: &Environment, registry: &Registry, handle: &SessionHandle) -> Option<String> {
    let (source, target, data_dir, delivered) = {
        let session = lock(handle);
        let own = session.working_copy_created && session.working_copy_unasked && !session.reads_source && session.has_working_copy();
        let delivered = session.delivered.clone().filter(|delivered| own && delivered.version == session.snapshot_version)?;
        (session.source.clone(), session.target.clone(), session.data_dir.clone(), delivered)
    };
    let Delivered { output, hash, copy_hash, .. } = delivered;
    let key = |path: &str| document_session_key(env, path);
    let copy = copies_of(proof, env, &data_dir, &source).into_iter().find(|copy| copy.is_at(env, &target))?;
    if key(&output) == key(&target)
        || hash_of(proof, &target).as_ref() != Some(&copy_hash)
        || hash_of(proof, &output).as_ref() != Some(&hash)
        || registry.in_use_elsewhere(env, handle, &target)
        || mixdog_fsio::remove_file(proof, &target).is_err()
    {
        return None;
    }
    change_copies(proof, env, &data_dir, &source, |copies| {
        copies.retain(|other| !other.is_at(env, &target) && !other.is_at(env, &output));
        if key(&output) != key(&source) {
            copies.push(CopyRecord { path: output.clone(), from: copy.from, hash });
        }
    });
    Some(output)
}

/// The file that holds the latest earlier edits of `source`: of its copies other than `target` the one edited last, or what was edited
/// on from that one as it is now.
fn edited_copy<P: ReadProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str, target: &str) -> Option<String> {
    let copies = copies_of(proof, env, data_dir, source);
    let edited = |copy: &CopyRecord| copy.hash != copy.from && !copy.is_at(env, target);
    if !copies.iter().any(edited) {
        return None;
    }
    let document = hash_of(proof, source)?;
    let mut newest = copies.into_iter().rev().find(|copy| edited(copy) && copy.hash != document && copy.is_held(proof))?;
    let mut passed = vec![document];
    while let Some(next) = copies_of(proof, env, data_dir, &newest.path)
        .into_iter()
        .rev()
        .find(|copy| edited(copy) && copy.from == newest.hash && !passed.contains(&copy.hash) && copy.is_held(proof))
    {
        passed.push(std::mem::replace(&mut newest, next).hash);
    }
    Some(newest.path)
}

/// Puts in the session's receipt the file that holds earlier edits of its document, when there is one.
pub(crate) fn note_earlier_edits<P: ReadProof>(proof: &P, env: &Environment, data_dir: &Path, handle: &SessionHandle) {
    let mut session = lock(handle);
    if let Some(copy) = edited_copy(proof, env, data_dir, &session.source, &session.target)
        && let Some(receipt) = session.create_receipt.get_or_insert_with(|| json!({})).as_object_mut()
    {
        let note = format!("{copy} holds earlier edits of this document that are not in this session. To go on with them, open that file instead.");
        receipt.insert("earlierEdits".to_owned(), Value::String(note));
    }
}

/// Makes room at the `target` a caller named: an earlier copy of `source` that holds something else moves to the next free name,
/// which is answered, and any other file, a copy the person changed since included, is refused.
pub(crate) fn set_aside<P: WriteProof>(
    proof: &P,
    note: &dyn WriteNote,
    env: &Environment,
    data_dir: &Path,
    source: &str,
    target: &str,
) -> Result<Option<String>, String> {
    if !exists(proof, target) {
        return Ok(None);
    }
    let held = hash_of(proof, target);
    if held.is_some() && held == hash_of(proof, source) {
        return Ok(None);
    }
    if !copies_of(proof, env, data_dir, source).iter().any(|copy| copy.is_at(env, target) && Some(&copy.hash) == held.as_ref()) {
        return Err(format!("{target} already exists and is not a copy of {source} as Mixdog left it, so it was not replaced: pass another output"));
    }
    let mut aside = suffixed(target, "-2");
    for number in 3.. {
        if !exists(proof, &aside) {
            break;
        }
        aside = suffixed(target, &format!("-{number}"));
    }
    note.note_write(Path::new(&aside));
    mixdog_fsio::rename(proof, target, &aside).map_err(|error| format!("the earlier copy {target} could not be set aside: {error}"))?;
    change_copies(proof, env, data_dir, source, |copies| {
        for copy in copies.iter_mut().filter(|copy| copy.is_at(env, target)) {
            copy.path.clone_from(&aside);
        }
    });
    Ok(Some(aside))
}

/// `defaultRenderOutput(source)`: the preview keeps the source's extension (`stores.docx`, `stores.pdf` and `stores.xlsx` side by
/// side render to `stores.docx.mixdog-preview.pdf` and its siblings, and each render no longer overwrites the pages the last one
/// had been reviewed from).
pub fn default_render_output(source: &str) -> String {
    let (folder, name) = split(source);
    join(&folder, &format!("{name}.mixdog-preview.pdf"))
}

/// `exists(path)`: the file can be read.
pub fn exists<P: ReadProof>(proof: &P, path: &str) -> bool {
    mixdog_fsio::exists(proof, path).unwrap_or(false)
}

/// `assertDocumentOutput(output, source)`: several operations take a folder (split_pages, rendered page images), so a caller
/// naturally points output at one here too. Writing the document onto a directory fails deep in a copy with an OS error that
/// names neither the field nor the document: the answer says what output is for, and what to pass.
pub fn assert_document_output<P: ReadProof>(proof: &P, output: String, source: &str) -> Result<String, String> {
    let Ok(entry) = mixdog_fsio::metadata(proof, &output) else {
        return Ok(output);
    };
    if !entry.is_dir() {
        return Ok(output);
    }
    let suggestion = join(&output, &split(&default_output(source)).1);
    Err(format!("Office output is the file to write, not a folder: {output} is a directory. Pass a file path such as {suggestion}."))
}

/// `materializeWorkingCopy(session)`: a session opened for reading holds the user's own file, and one saved as an output holds that
/// output. Before the next edit it takes a working copy of it, so the edit lands beside the document instead of inside it. Answers
/// the file the edit writes.
pub fn materialize_working_copy<P: WriteProof>(
    proof: &P,
    note: &dyn WriteNote,
    env: &Environment,
    registry: &Registry,
    handle: &SessionHandle,
) -> Result<String, String> {
    let (reads_source, source, current, data_dir) = {
        let session = lock(handle);
        (session.reads_source, session.source.clone(), session.target.clone(), session.data_dir.clone())
    };
    if !reads_source {
        return Ok(current);
    }
    let target = free_copy(proof, env, registry, &data_dir, &source, false);
    let existed = exists(proof, &target);
    mixdog_fsio::create_dir_all(proof, dirname(&target)).map_err(|error| error.to_string())?;
    note.note_write(Path::new(&target));
    mixdog_fsio::copy(proof, &current, &target).map_err(|error| error.to_string())?;
    remember_copy(proof, env, &data_dir, &source, &target);
    registry.retarget(env, handle, target.clone());
    let mut session = lock(handle);
    session.reads_source = false;
    session.working_copy_created = !existed;
    session.working_copy_unasked = true;
    session.delivered = None;
    session.known_files.copied(Path::new(&current), Path::new(&target));
    Ok(target)
}

/// `fullPath(path, cwd)`: an absolute path stays itself, a relative one is taken against the call's folder (the process's
/// when the call names none).
pub fn full_path(path: &str, cwd: &str) -> Result<String, String> {
    if path.is_empty() {
        return Err("path is required".to_owned());
    }
    Ok(nodepath::resolve_host(&[cwd, path]))
}

/// `editableTarget(args, cwd, source)`: the file an edit lands in. It is never the source itself.
pub fn editable_target<P: ReadProof>(
    proof: &P,
    env: &Environment,
    registry: &Registry,
    data_dir: &Path,
    args: &Value,
    cwd: &str,
    source: &str,
) -> Result<String, String> {
    let output = args.get("output").filter(|output| mixdog_office_base::values::truthy(output));
    let target = match output {
        Some(output) => assert_document_output(proof, full_path(&mixdog_js::value_to_string(output), cwd)?, source)?,
        None => free_copy(proof, env, registry, data_dir, source, true),
    };
    if js_to_lowercase(&target) == js_to_lowercase(source) {
        return Err("background/portable editing requires an output path different from the source".to_owned());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use mixdog_fsio::Unlaned;
    use mixdog_office_base::write_note::NoWriteNote;

    use super::super::registry::tests::{environment, session};
    use super::*;

    fn put(path: &str, text: &str) {
        mixdog_fsio::write(&Unlaned, path, text).expect("write");
    }

    /// What a call that writes the document leaves, whether or not it counts as an edit.
    fn write(env: &Environment, handle: &SessionHandle, copy: &str, text: &str) {
        put(copy, text);
        lock(handle).wrote_document = true;
        remember_edit(&Unlaned, env, handle);
    }

    /// A session on a working copy of its own that Mixdog wrote "edited" to, with the copy's path and one for an output.
    fn edited_session(env: &Environment) -> (tempfile::TempDir, Registry, SessionHandle, String, String) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let (source, copy, output) = (path("a.docx"), path("a.mixdog-edit.docx"), path("out.docx"));
        put(&source, "source");
        put(&copy, "source");
        remember_copy(&Unlaned, env, dir.path(), &source, &copy);
        let handle = session("office_1", &copy);
        {
            let mut session = lock(&handle);
            session.source = source;
            session.data_dir = dir.path().to_path_buf();
            session.working_copy_created = true;
            session.working_copy_unasked = true;
            session.snapshot_version = 1;
        }
        let registry = Registry::new();
        registry.index(env, &handle);
        write(env, &handle, &copy, "edited");
        (dir, registry, handle, copy, output)
    }

    #[test]
    fn a_copy_changed_outside_before_the_save_is_never_deleted() {
        let env = environment(cfg!(windows));
        let (_dir, registry, handle, copy, output) = edited_session(&env);
        put(&copy, "the person's");
        put(&output, "the person's");
        assert!(!settle_on_output(&Unlaned, &NoWriteNote, &env, &registry, &handle, &output));
        // A finalize writes the copy, whose record calls it Mixdog's from then on.
        write(&env, &handle, &copy, "the person's, numbered");
        assert_eq!(remove_delivered_copy(&Unlaned, &env, &registry, &handle), None);
        put(&output, "the person's, numbered");
        assert!(!settle_on_output(&Unlaned, &NoWriteNote, &env, &registry, &handle, &output));
        assert_eq!(remove_delivered_copy(&Unlaned, &env, &registry, &handle), None);
        assert!(exists(&Unlaned, &copy));
    }

    #[test]
    fn a_copy_written_after_the_save_is_kept_though_no_edit_was_counted() {
        let env = environment(cfg!(windows));
        let (_dir, registry, handle, copy, output) = edited_session(&env);
        put(&output, "edited");
        // Another session on the output keeps the copy at the save.
        let other = session("office_2", &output);
        registry.index(&env, &other);
        assert!(!settle_on_output(&Unlaned, &NoWriteNote, &env, &registry, &handle, &output));
        registry.release(&env, &other);
        write(&env, &handle, &copy, "edited, numbered");
        assert_eq!(remove_delivered_copy(&Unlaned, &env, &registry, &handle), None);
        assert!(exists(&Unlaned, &copy));
        // Once it holds what was saved again, it goes.
        write(&env, &handle, &copy, "edited");
        assert_eq!(remove_delivered_copy(&Unlaned, &env, &registry, &handle), Some(output));
        assert!(!exists(&Unlaned, &copy));
    }

    #[test]
    fn the_working_copy_sits_beside_the_source_and_keeps_its_extension() {
        let source = Path::new("work").join("report.v2.docx").to_string_lossy().into_owned();
        assert_eq!(default_output(&source), Path::new("work").join("report.v2.mixdog-edit.docx").to_string_lossy());
        assert_eq!(default_render_output(&source), Path::new("work").join("report.v2.docx.mixdog-preview.pdf").to_string_lossy());
        assert_eq!(stem(&source), "report.v2");
        assert_eq!(dirname("report.docx"), ".");
    }

    #[test]
    fn a_path_is_required_and_a_relative_one_follows_the_call_folder() {
        assert_eq!(full_path("", "x"), Err("path is required".to_owned()));
        let base = std::env::temp_dir().to_string_lossy().into_owned();
        assert_eq!(full_path("a/b.docx", &base).expect("path"), nodepath::resolve_host(&[&base, "a/b.docx"]));
    }
}
