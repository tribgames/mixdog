//! The paths and working copies of a session: `fullPath`, `defaultOutput`, `defaultRenderOutput`, `assertDocumentOutput`,
//! `editableTarget` and `materializeWorkingCopy` of `core/office-sessions.mjs`.
//!
//! The user's own document is never written in place. A session that edits works on `<name>.mixdog-edit.<ext>` beside the
//! source (or on the `output` the caller named); a session that only reads opens the source itself and takes the working
//! copy when the first edit comes. What an earlier copy holds is kept: a new one takes the next free name
//! (`<name>.mixdog-edit-2.<ext>`), and at a named `output` the earlier copy is set aside. That a file at a named `output` is a copy of
//! this source is read from a record Mixdog keeps of the copies it makes; any other file there is refused.
//!
//! `readComSavedCopy` (the live Office document saved to a copy and read as a package) lives in the snapshot module, where the
//! snapshot of a protected sheet needs it; it is re-exported here so open, create and the snapshot use one.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use mixdog_fsio::{ReadProof, WriteProof};
use mixdog_js::{js_to_lowercase, nodepath};
use mixdog_office_base::values::sha256;
use mixdog_office_base::write_note::WriteNote;
use mixdog_office_design::library::Environment;
use serde_json::Value;

use super::SessionHandle;
use super::registry::{Registry, document_session_key, lock};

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
    let (folder, name) = split(source);
    let extension = extension_of(&name);
    join(&folder, &format!("{}.mixdog-edit{extension}", &name[..name.len() - extension.len()]))
}

/// `path` with `-<number>` before its extension.
fn numbered(path: &str, number: usize) -> String {
    let (folder, name) = split(path);
    let extension = extension_of(&name);
    join(&folder, &format!("{}-{number}{extension}", &name[..name.len() - extension.len()]))
}

/// Whether copying `source` to `target` would lose what a file there holds; one that cannot be read counts as such.
fn holds_other<P: ReadProof>(proof: &P, source: &str, target: &str) -> Result<bool, String> {
    if !exists(proof, target) {
        return Ok(false);
    }
    let Ok(held) = mixdog_fsio::read(proof, target) else { return Ok(true) };
    Ok(mixdog_fsio::read(proof, source).map_err(|error| error.to_string())? != held)
}

/// The working copy a session on `source` takes: the first of its names that no session holds and where nothing is lost. With
/// `join_session`, a name an open session on the same source holds is the answer, for that session to be joined.
fn free_copy<P: ReadProof>(proof: &P, env: &Environment, registry: &Registry, source: &str, join_session: bool) -> Result<String, String> {
    let mut target = default_output(source);
    for number in 2.. {
        let holder = registry.for_document(env, &target).map(|held| lock(&held).source.clone());
        let taken = match holder {
            Some(of) => !(join_session && document_session_key(env, &of) == document_session_key(env, source)),
            None => holds_other(proof, source, &target)?,
        };
        if !taken {
            break;
        }
        target = numbered(&default_output(source), number);
    }
    Ok(target)
}

/// The folder of the data directory with a record for each copy: the source's key, and the copy's path on the next line.
const COPY_RECORDS: &str = "office-copies";

/// Where the record of the copy at `target` is kept.
fn copy_record(env: &Environment, data_dir: &Path, target: &str) -> PathBuf {
    data_dir.join(COPY_RECORDS).join(sha256(document_session_key(env, target)))
}

/// Records that the file at `target` is Mixdog's copy of `source`. Not recorded, a later session with the same `output` is refused,
/// so nothing is lost.
pub(crate) fn remember_copy<P: WriteProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str, target: &str) {
    let record = copy_record(env, data_dir, target);
    let _ = mixdog_fsio::create_dir_all(proof, data_dir.join(COPY_RECORDS))
        .and_then(|()| mixdog_fsio::write(proof, record, format!("{}\n{target}", document_session_key(env, source))));
}

/// The newest copy of `source`, other than `target`, that holds something else than `source` does, and when it was written.
fn newest_copy<P: ReadProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str, target: &str) -> Option<(SystemTime, String)> {
    let (of, own) = (document_session_key(env, source), document_session_key(env, target));
    let records = mixdog_fsio::read_dir(proof, data_dir.join(COPY_RECORDS)).into_iter().flatten().flatten();
    let recorded = records.filter_map(|record| {
        let text = mixdog_fsio::read_to_string(proof, record.path()).ok()?;
        text.split_once('\n').filter(|(copied, _)| *copied == of).map(|(_, copy)| copy.to_owned())
    });
    // An older version made its copies without a record.
    recorded
        .chain([default_output(source)])
        .filter(|copy| document_session_key(env, copy) != own && holds_other(proof, source, copy).unwrap_or(false))
        .filter_map(|copy| Some((mixdog_fsio::metadata(proof, &copy).ok()?.modified().ok()?, copy)))
        .max()
}

/// The file that holds the latest earlier edits of `source`: its newest copy, or the newer copy an edit of that one made.
pub(crate) fn edited_copy<P: ReadProof>(proof: &P, env: &Environment, data_dir: &Path, source: &str, target: &str) -> Option<String> {
    let (mut written, mut newest) = newest_copy(proof, env, data_dir, source, target)?;
    while let Some((later, copy)) = newest_copy(proof, env, data_dir, &newest, target).filter(|(later, _)| *later > written) {
        (written, newest) = (later, copy);
    }
    Some(newest)
}

/// Makes room at the `target` a caller named: an earlier copy of `source` that holds something else moves to the next free name,
/// which is answered, and a file that is not Mixdog's copy of `source` is refused.
pub(crate) fn set_aside<P: WriteProof>(
    proof: &P,
    note: &dyn WriteNote,
    env: &Environment,
    data_dir: &Path,
    source: &str,
    target: &str,
) -> Result<Option<String>, String> {
    if !holds_other(proof, source, target)? {
        return Ok(None);
    }
    let key = |path: &str| document_session_key(env, path);
    let recorded = mixdog_fsio::read_to_string(proof, copy_record(env, data_dir, target)).is_ok_and(|of| of.lines().next() == Some(key(source).as_str()));
    if !recorded && key(target) != key(&default_output(source)) {
        return Err(format!("{target} already exists and is not a copy Mixdog made of {source}, so it was not replaced: pass another output"));
    }
    let mut aside = numbered(target, 2);
    for number in 3.. {
        if !exists(proof, &aside) {
            break;
        }
        aside = numbered(target, number);
    }
    note.note_write(Path::new(&aside));
    mixdog_fsio::rename(proof, target, &aside).map_err(|error| format!("the earlier copy {target} could not be set aside: {error}"))?;
    remember_copy(proof, env, data_dir, source, &aside);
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

/// `materializeWorkingCopy(session)`: a session opened for reading holds the user's own file. Before the first edit it takes the
/// working copy it would have had, so the edit lands beside the document instead of inside it. Answers the file the edit
/// writes.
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
    let target = free_copy(proof, env, registry, &source, false)?;
    let existed = exists(proof, &target);
    mixdog_fsio::create_dir_all(proof, dirname(&target)).map_err(|error| error.to_string())?;
    note.note_write(Path::new(&target));
    mixdog_fsio::copy(proof, &source, &target).map_err(|error| error.to_string())?;
    remember_copy(proof, env, &data_dir, &source, &target);
    registry.retarget(env, handle, target.clone());
    let mut session = lock(handle);
    session.reads_source = false;
    session.working_copy_created = !existed;
    session.known_files.copied(Path::new(&source), Path::new(&target));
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
pub fn editable_target<P: ReadProof>(proof: &P, env: &Environment, registry: &Registry, args: &Value, cwd: &str, source: &str) -> Result<String, String> {
    let output = args.get("output").filter(|output| mixdog_office_base::values::truthy(output));
    let target = match output {
        Some(output) => assert_document_output(proof, full_path(&mixdog_js::value_to_string(output), cwd)?, source)?,
        None => free_copy(proof, env, registry, source, true)?,
    };
    if js_to_lowercase(&target) == js_to_lowercase(source) {
        return Err("background/portable editing requires an output path different from the source".to_owned());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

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
