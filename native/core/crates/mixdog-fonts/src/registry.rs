//! The registered faces, in registration order, grouped by family name as `GlobalFonts` groups them.
//!
//! A family is found by its exact registered name (the match is case-sensitive: `arial` is not `Arial`). Faces of a
//! family keep the order they were registered in, which decides ties between styles of equal score. A face
//! registered under an alias takes that name for its family, whatever its name table says. The registry is built by
//! the caller, then shared behind an `Arc` and not changed.

use std::collections::HashMap;
use std::io::Read;
use std::io::Seek;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_fsio::ReadProof;

use crate::face::Face;
use crate::face::FontError;
use crate::face::FontStyle;

/// The position of a face in registration order.
pub type FaceId = usize;

/// How deep `register_dir` follows folders.
const MAX_DEPTH: usize = 8;

#[derive(Debug)]
struct Registered {
    face: Arc<Face>,
    family: String,
    path: Option<PathBuf>,
}

/// One family as `GlobalFonts.families` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilyEntry {
    pub family: String,
    /// The style of each face, in registration order.
    pub styles: Vec<FontStyle>,
}

#[derive(Debug, Default)]
pub struct Registry {
    faces: Vec<Registered>,
    /// Family names in the order their first face was registered, each with its face ids in registration order.
    families: Vec<(String, Vec<FaceId>)>,
    by_name: HashMap<String, usize>,
    aliases: HashMap<String, String>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a face under `family` (its own family name when `None`). A face already registered from the same
    /// file under the same family is not added again; its id is returned.
    pub fn register(&mut self, face: Arc<Face>, family: Option<&str>, path: Option<&Path>) -> FaceId {
        let family = family.map_or_else(|| face.family.clone(), str::to_owned);
        if let Some(path) = path {
            let same = self.faces.iter().position(|known| known.family == family && known.path.as_deref() == Some(path) && known.face.index() == face.index());
            if let Some(id) = same {
                return id;
            }
        }
        let id = self.faces.len();
        self.faces.push(Registered { face, family: family.clone(), path: path.map(Path::to_path_buf) });
        match self.by_name.get(&family) {
            Some(slot) => self.families[*slot].1.push(id),
            None => {
                self.by_name.insert(family.clone(), self.families.len());
                self.families.push((family, vec![id]));
            }
        }
        id
    }

    /// Registers all faces in the file, returning the first face id for compatibility.
    pub fn register_file<P: ReadProof>(&mut self, proof: &P, path: &Path, family: Option<&str>) -> Result<FaceId, FontError> {
        let bytes = mixdog_fsio::read(proof, path).map_err(|error| FontError::Unreadable(format!("{}: {error}", path.display())))?;
        self.register_bytes(path, bytes, family).map(|ids| ids[0])
    }

    /// Registers all faces from a retained snapshot, returning the first face id for compatibility.
    pub fn register_described(&mut self, path: &Path, data: &[u8], family: Option<&str>) -> Result<FaceId, FontError> {
        self.register_bytes(path, data.to_vec(), family).map(|ids| ids[0])
    }

    /// Registers every collection member in index order. Parsing finishes before the registry is changed.
    /// All members share immutable bytes; a later change to the source file cannot change this registration.
    pub fn register_bytes(&mut self, path: &Path, data: Vec<u8>, family: Option<&str>) -> Result<Vec<FaceId>, FontError> {
        let faces = Face::load_all_at(path, data)?;
        if faces.is_empty() {
            return Err(FontError::NotAFont("font collection contains no faces".to_owned()));
        }
        Ok(faces.into_iter().map(|face| self.register(Arc::new(face), family, Some(path))).collect())
    }

    /// Registers files recursively in upper-cased name order and collection members in index order.
    /// Invalid files are skipped. Returns the number of newly registered faces (duplicates do not count).
    pub fn register_dir<P: ReadProof>(&mut self, proof: &P, dir: &Path) -> usize {
        let mut files = Vec::new();
        collect_font_files(proof, dir, 0, &mut files);
        let before = self.len();
        for path in files {
            let _ = self.register_scanned(proof, &path);
        }
        self.len() - before
    }

    /// Registers every face of the file at `path` by what the file describes, keeping no bytes; a face's bytes are read
    /// when a text first needs it.
    fn register_scanned<P: ReadProof>(&mut self, proof: &P, path: &Path) -> Result<(), FontError> {
        let mut file = mixdog_fsio::File::open(proof, path).map_err(|error| FontError::Unreadable(format!("{}: {error}", path.display())))?;
        self.register_scanned_reader(path, &mut file)
    }

    fn register_scanned_reader<R: Read + Seek>(&mut self, path: &Path, reader: &mut R) -> Result<(), FontError> {
        let faces = Face::scanned_from_reader(path, reader)?;
        for face in faces {
            self.register(Arc::new(face), None, Some(path));
        }
        Ok(())
    }

    /// `GlobalFonts.setAlias(font_name, alias)`: `alias` resolves to the family `font_name`. An alias never hides a
    /// registered family of the same name.
    pub fn set_alias(&mut self, font_name: &str, alias: &str) {
        self.aliases.insert(alias.to_owned(), font_name.to_owned());
    }

    /// The face with this id.
    pub fn face(&self, id: FaceId) -> &Arc<Face> {
        &self.faces[id].face
    }

    /// The family a face is registered under.
    pub fn family_of(&self, id: FaceId) -> &str {
        &self.faces[id].family
    }

    /// The file a face was registered from, when it came from one.
    pub fn path_of(&self, id: FaceId) -> Option<&Path> {
        self.faces[id].path.as_deref()
    }

    pub fn len(&self) -> usize {
        self.faces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// The ids of a family's faces by exact name (an alias resolves to the family it names).
    pub fn family(&self, name: &str) -> Option<&[FaceId]> {
        let slot = self.by_name.get(name).or_else(|| self.aliases.get(name).and_then(|target| self.by_name.get(target)))?;
        Some(&self.families[*slot].1)
    }

    /// The family of the first registered face: what a name that is not registered resolves to.
    pub fn default_family(&self) -> Option<&[FaceId]> {
        self.families.first().map(|(_, ids)| ids.as_slice())
    }

    /// `GlobalFonts.families`.
    pub fn families(&self) -> Vec<FamilyEntry> {
        self.families
            .iter()
            .map(|(family, ids)| FamilyEntry { family: family.clone(), styles: ids.iter().map(|id| self.faces[*id].face.style).collect() })
            .collect()
    }

    /// The registered family names in registration order.
    pub fn family_names(&self) -> impl Iterator<Item = &str> {
        self.families.iter().map(|(family, _)| family.as_str())
    }
}

fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| ["ttf", "otf", "ttc", "otc"].iter().any(|known| extension.eq_ignore_ascii_case(known)))
}

/// The font files under `dir`, a folder's entries sorted by upper-cased name before any is entered.
fn collect_font_files<P: ReadProof>(proof: &P, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = mixdog_fsio::read_dir(proof, dir) else { return };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_uppercase());
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = entry.file_type(proof) else { continue };
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                collect_font_files(proof, &path, depth + 1, out);
            }
        } else if (kind.is_file() || (kind.is_symlink() && mixdog_fsio::is_file(proof, &path))) && is_font_file(&path) {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountedReader {
        inner: std::io::Cursor<Vec<u8>>,
        bytes_read: u64,
        ranges: Vec<std::ops::Range<u64>>,
    }

    impl CountedReader {
        fn new(data: Vec<u8>) -> Self {
            Self { inner: std::io::Cursor::new(data), bytes_read: 0, ranges: Vec::new() }
        }

        fn touched(&self, span: std::ops::Range<u64>) -> bool {
            self.ranges.iter().any(|read| read.start < span.end && span.start < read.end)
        }
    }

    impl Read for CountedReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let start = self.inner.position();
            let count = self.inner.read(buf)?;
            if count > 0 {
                self.ranges.push(start..start + count as u64);
                self.bytes_read += count as u64;
            }
            Ok(count)
        }
    }

    impl Seek for CountedReader {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn overlapping_collection_tables_read_the_shared_bytes_once() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts/LiberationSans-Regular.ttf");
        let mut font = mixdog_fsio::read(&mixdog_fsio::Unlaned, &path).unwrap();
        let raw = ttf_parser::RawFace::parse(&font, 0).unwrap();
        let name = raw.table_records.into_iter().find(|record| record.tag.to_bytes() == *b"name").unwrap();
        let directory_end = 12 + usize::from(raw.table_records.len()) * 16;
        let mut ttc = b"ttcf\0\x01\0\0\0\0\0\x02\0\0\0\x14\0\0\0\x14".to_vec();
        for record in font[12..directory_end].chunks_exact_mut(16) {
            let offset = if &record[..4] == b"post" {
                record[12..16].copy_from_slice(&8u32.to_be_bytes());
                name.offset + 4
            } else {
                u32::from_be_bytes(record[8..12].try_into().unwrap())
            };
            record[8..12].copy_from_slice(&(offset + 20).to_be_bytes());
        }
        ttc.extend(font);
        let mut reader = CountedReader::new(ttc);
        assert_eq!(Face::scanned_from_reader(&path, &mut reader).unwrap().len(), 2);
        let shared = u64::from(name.offset) + 24;
        assert_eq!(reader.ranges.iter().filter(|span| span.contains(&shared)).count(), 1);
    }
}
