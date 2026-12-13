//! The paired-device list as last reported by the relay (`clients.json`), kept for the names it gives the devices, plus
//! revocations asked for while the relay link was closed and the secure-desktop controller keys owed a revoke. Display fields only:
//! no tokens.
//!
//! Beside it, in a file of its own (`devices.json`), the [`DeviceBook`]: this PC's own record of which credentials are paired
//! devices, the device key each must sign its handshake with, and which it unpaired. The relay names a phone's credential; the
//! book alone says whether that credential is a paired device, and the device key proves it. A listing from the relay never adds to
//! it (but once, the first after an upgrade from a version without it), and the paired-device list shows what the book holds. An
//! earlier version neither reads nor writes that file, so a rollback leaves the book as it was.
//!
//! Each credential is in one state: not known, unbound, committed, approved (committed, its approval not yet confirmed), bound, or
//! unpaired. An approval here never makes a credential paired by itself: it is approved until the phone that opened the approval
//! presents its secret in a hello signed with the key whose id the credential is, which binds that key (and takes the credential
//! back from an unpair). Only that confirmation, an unpair, a rotation and the two one-time entries of an upgrade (an earlier
//! version's roster, the relay's first listing) change which credentials are paired.
//!
//! All of that is device keys' ([`crate::DEVICE_KEYS`]). Off, the roster is 1.5.5's alone ([`super::roster_1_5_5`]), read and written
//! as that version did: no book, no mark that one was made, no `deviceBook` member, and a phone is refused only for naming no
//! credential or one whose unpair is queued.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mixdog_rt::InLane;
use mixdog_store::fsio::WriteLane;
use serde::{Deserialize, Serialize};

use super::files::E2EE_FILE;
use super::roster_1_5_5 as v1_5_5;
use super::secret::{SecretError, read_raw, write_secret};
use crate::clients::is_credential_id;
use crate::e2ee::{device_key_id, is_device_key_id};

const FILE: &str = "clients.json";
const BOOK_FILE: &str = "devices.json";
/// Written once a book is on disk, and never removed: an earlier version touches neither it nor the book, so it outlasts a rollback
/// that drops the roster's `deviceBook` mark, and a book missing beside it is a lost book, never an upgrade's first start.
const BOOK_MADE_FILE: &str = "devices.made";

/// What a book keeps of a roster file's bytes ([`DeviceBook::rosters`]).
fn digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Every write of the book, the roster and the mark that a book was made.
fn put<L: WriteLane>(lane: &InLane<L>, path: &Path, bytes: &[u8]) -> Result<(), SecretError> {
    #[cfg(test)]
    tests::faults::check(path)?;
    write_secret(lane, path, bytes)
}

fn from_1_5_5(row: v1_5_5::ClientInfo) -> ClientInfo {
    let v1_5_5::ClientInfo { id, name, platform, browser, created_at, last_seen_at, online, pending_removal } = row;
    ClientInfo { id, name, platform, browser, created_at, last_seen_at, online, pending_removal }
}

fn to_1_5_5(row: &ClientInfo) -> v1_5_5::ClientInfo {
    let ClientInfo { id, name, platform, browser, created_at, last_seen_at, online, pending_removal } = row.clone();
    v1_5_5::ClientInfo { id, name, platform, browser, created_at, last_seen_at, online, pending_removal }
}

pub const MAX_OWED_KEYS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub browser: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    #[serde(default)]
    pub online: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_removal: bool,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    clients: Vec<ClientInfo>,
    pending_revokes: Vec<String>,
    controller_keys: BTreeMap<String, String>,
    repair_required: bool,
    #[serde(default)]
    owed_access_keys: Vec<String>,
    #[serde(default)]
    owed_access_unknown: u64,
    /// Set by this version on every write, and dropped by an earlier version when it rewrites the file: so no file that version
    /// writes has the bytes of one this version wrote ([`DeviceBook::rosters`]).
    #[serde(default)]
    device_book: bool,
}

/// The credentials this PC takes a phone as, and how: the book alone decides it. A credential in none of `unbound`, `committed` and
/// `keys` is not a paired device. Every member but `approvals` is written always and read as required: a file without one is no
/// book this version wrote.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceBook {
    /// Paired before device keys (an earlier version approved them), no key bound yet: a pairing-secret hello is taken, and the
    /// first key a signed hello presents binds.
    unbound: BTreeSet<String>,
    /// Approved under its device key's id, that key not seen yet: only that key is taken, and it binds. When it was approved (0:
    /// by an earlier version).
    committed: BTreeMap<String, i64>,
    /// Of the committed credentials, those approved here and not confirmed yet, with the digest of each approval secret sealed to
    /// a claimant ([`crate::e2ee::approval_digest`]): taken only with the key whose id the credential is and one of these secrets.
    /// Until then the credential is not a paired device (an unpair of it stays in force).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    approvals: BTreeMap<String, Vec<String>>,
    keys: BTreeMap<String, BoundKey>,
    /// Unpaired on this PC: neither a listing nor an earlier version's roster makes one a paired device again, only an approval here
    /// that its phone confirms.
    unpaired: BTreeSet<String>,
    /// The last hello refused as a credential that takes one device key alone: signed with another key, or with none.
    refused: BTreeMap<String, Refusal>,
    /// The relay's first listing since the book was made from an earlier version's roster has been taken in: until then a credential
    /// the book does not hold may be one that roster missed, and is neither taken nor refused for good.
    listed: bool,
    /// The SHA-256 of each `clients.json` this book has taken account of: the one on disk when the book was written and the one
    /// written after it (the book is written first, so a write that fails or a process that ends between the two leaves one of them).
    /// A roster with neither was written by an earlier version since (a rollback), and is taken in once ([`Roster::reconciled`]).
    rosters: BTreeSet<String>,
    /// The pairing reset is due ([`Roster::repair_required`]), kept here too so that a roster written by an earlier version, or not
    /// written at all, cannot drop it.
    repair_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoundKey {
    key: String,
    bound_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Refusal {
    /// Empty for a hello without a device key.
    key_id: String,
    at: i64,
}

impl DeviceBook {
    fn holds(&self, id: &str) -> bool {
        self.unbound.contains(id) || self.committed.contains_key(id) || self.keys.contains_key(id)
    }

    /// A device an earlier version paired: one with a device key's id takes that key alone, any other the first it signs with. An id
    /// no unpair could name is not taken in. Whether it was.
    fn take_in(&mut self, id: &str) -> bool {
        if !is_credential_id(id) {
            return false;
        }
        if is_device_key_id(id) {
            self.committed.insert(id.to_owned(), 0);
        } else {
            self.unbound.insert(id.to_owned());
        }
        true
    }

    fn forget(&mut self, id: &str) {
        self.unbound.remove(id);
        self.committed.remove(id);
        self.approvals.remove(id);
        self.keys.remove(id);
        self.refused.remove(id);
    }
}

/// How a phone that the relay names by a credential is taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceCheck {
    /// Not a paired device (never paired, or unpaired): refused.
    Unpaired,
    /// Not in the book, which has not taken in the relay's first listing yet: turned away until it has.
    NotListedYet,
    /// Paired before device keys with no device key bound yet: a pairing-secret hello is taken, and a hello signed with a device
    /// key binds it.
    Unbound,
    /// Approved under its device key's id by an earlier version: only a hello signed with the device key whose id the credential
    /// is is taken, and binds it.
    Committed,
    /// Approved here, not confirmed yet: only a hello signed with the device key whose id the credential is, presenting an approval
    /// secret whose digest is one of these, is taken, and binds it.
    Approved(Vec<String>),
    /// Only a hello signed with this device key is taken.
    Bound(String),
}

/// What binding a device key to a credential came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// The credential was bound to this key already.
    Bound,
    /// The key is bound to the credential now. `earlier`: a device paired before device keys, whose first key this is.
    Secured { earlier: bool },
    /// The credential takes another key: the key is refused. `recorded`: the refusal was written (it is shown).
    Taken { recorded: bool },
    /// The credential is not a paired device.
    Refused,
}

/// What the paired-device list shows of a device's key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSecurity {
    /// `secured`: only its device key is taken. `open`: paired before device keys, no key bound yet: until its next signed hello,
    /// any phone holding the pairing secret that the relay names as it is taken as it.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secured_at: Option<i64>,
    /// When a hello signed with another key was last refused as this device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerKeyRecord {
    pub client_id: String,
    pub public_key: String,
    pub unpaired: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwedAccess {
    pub keys: Vec<String>,
    pub unknown: u64,
}

pub fn is_controller_key(value: &str) -> bool {
    use base64::Engine;
    value.len() == 87
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value).is_ok_and(|bytes| bytes.len() == 65 && bytes[0] == 4)
}

fn ids(clients: &[ClientInfo]) -> BTreeSet<String> {
    clients.iter().map(|client| client.id.clone()).collect()
}

fn clip(value: &str, max: usize) -> String {
    mixdog_js::slice_utf16(value, max)
}

fn normalized(row: &ClientInfo) -> Option<ClientInfo> {
    (!row.id.is_empty()).then(|| ClientInfo {
        id: clip(&row.id, 80),
        name: clip(&row.name, 80),
        platform: clip(&row.platform, 80),
        browser: clip(&row.browser, 80),
        created_at: row.created_at,
        last_seen_at: row.last_seen_at,
        online: false,
        pending_removal: false,
    })
}

/// Strict reading: a wrong shape is damage, never an empty list.
fn parse(bytes: &[u8]) -> Option<Stored> {
    let mut stored: Stored = serde_json::from_slice(bytes).ok()?;
    if !stored.owed_access_keys.iter().all(|key| is_controller_key(key)) {
        return None;
    }
    stored.controller_keys.retain(|id, key| !id.is_empty() && is_controller_key(key));
    stored.clients = stored.clients.iter().filter_map(normalized).collect();
    Some(stored)
}

/// Strict reading: a key that is no P-256 point is damage.
fn parse_book(bytes: &[u8]) -> Option<DeviceBook> {
    let book: DeviceBook = serde_json::from_slice(bytes).ok()?;
    book.keys.iter().all(|(id, bound)| !id.is_empty() && is_controller_key(&bound.key)).then_some(book)
}

/// Keeps the bytes of a damaged file beside it.
fn set_aside<L: WriteLane>(lane: &InLane<L>, path: &Path, bytes: &[u8]) {
    let mut aside = path.as_os_str().to_owned();
    aside.push(".corrupt");
    let _ = write_secret(lane, &PathBuf::from(aside), bytes);
}

/// A listing whose write failed. `taken`: the devices the first listing after the upgrade took in that the book holds all the same
/// (it is written first; the roster after it was not).
#[derive(Debug)]
pub struct NotWritten {
    pub taken: Vec<String>,
    pub error: SecretError,
}

/// Which write of a change failed.
enum Unwritten {
    Book(SecretError),
    Roster(SecretError),
}

/// Memory as it was before a change: what a failed write puts back.
struct Saved {
    state: Stored,
    book: DeviceBook,
    revocations: BTreeMap<String, u64>,
}

pub struct Roster {
    path: PathBuf,
    book_path: PathBuf,
    state: Stored,
    book: DeviceBook,
    /// Queued revocation → its instance (this run only: no acknowledgement outlives a restart).
    revocations: BTreeMap<String, u64>,
    last_revocation: u64,
    /// The SHA-256 of the roster file on disk, as read or last written; empty while there is none.
    disk: String,
    /// With device keys off: the roster as 1.5.5 keeps it, which every call goes to; nothing else is read or written.
    plain: Option<v1_5_5::Roster>,
}

impl Roster {
    /// The roster in `dir`, with device keys as this version ships them ([`crate::DEVICE_KEYS`]).
    pub fn load<L: WriteLane>(lane: &InLane<L>, dir: &Path) -> Result<Self, SecretError> {
        Self::load_with(lane, dir, crate::DEVICE_KEYS)
    }

    /// Off (`device_keys` false): 1.5.5's roster, loaded as 1.5.5 loads it; a device book, its mark or a `deviceBook` member an
    /// earlier build left is neither read nor touched (the member goes with the next write, as 1.5.5 drops it).
    ///
    /// On: the book alone decides which credentials are paired devices; the roster beside it is read for names, queued revocations
    /// and controller keys, and, when an earlier version wrote it since the book last took account of it ([`DeviceBook::rosters`]),
    /// for what that version did, taken in once ([`Self::reconciled`]) and written into the book before anything else.
    ///
    /// Damage of the roster keeps the bytes beside the file and sets `repair_required`: the revocations it held are unknown, so every
    /// paired device is revoked by the pairing reset that flag asks for. Damage of the device book keeps its bytes too, and its loss
    /// once a book was made ([`BOOK_MADE_FILE`], or a roster this version wrote) is damage as well: which keys it bound and which
    /// devices it unpaired is unknown, and the relay's roster cannot stand in for it (it would open what was bound and pair again
    /// what was unpaired), so the book made in its place pairs nothing, keeps every credential the roster names unpaired and holds
    /// the reset as due. A book that cannot be read fails the load, which is tried again: nothing is made in its place.
    pub fn load_with<L: WriteLane>(lane: &InLane<L>, dir: &Path, device_keys: bool) -> Result<Self, SecretError> {
        let mut roster = Self {
            path: dir.join(FILE),
            book_path: dir.join(BOOK_FILE),
            state: Stored::default(),
            book: DeviceBook::default(),
            revocations: BTreeMap::new(),
            last_revocation: 0,
            disk: String::new(),
            plain: None,
        };
        if !device_keys {
            roster.plain = Some(v1_5_5::Roster::load(lane, dir)?);
            return Ok(roster);
        }
        let mut damaged = false;
        let earlier = match read_raw(lane, &roster.path) {
            Ok(Some(bytes)) => {
                roster.disk = digest(&bytes);
                match parse(&bytes) {
                    Some(stored) => {
                        roster.state = stored;
                        true
                    }
                    None => {
                        set_aside(lane, &roster.path, &bytes);
                        damaged = true;
                        false
                    }
                }
            }
            Ok(None) => false,
            Err(_) => {
                damaged = true;
                false
            }
        };
        if damaged {
            roster.state.repair_required = true;
            roster.state.owed_access_unknown = 1;
        }
        let book = match read_raw(lane, &roster.book_path)? {
            Some(bytes) => {
                let parsed = parse_book(&bytes);
                if parsed.is_none() {
                    set_aside(lane, &roster.book_path, &bytes);
                }
                Some(parsed)
            }
            None => None,
        };
        let made_path = dir.join(BOOK_MADE_FILE);
        let made = read_raw(lane, &made_path)?.is_some();
        // Made from the roster on disk (taken in from it, or in place of a book lost or never made): written roster first.
        let mut taken_in = true;
        roster.book = match book {
            Some(Some(book)) if earlier && !book.rosters.contains(&roster.disk) => roster.reconciled(book),
            Some(Some(book)) => {
                taken_in = false;
                book
            }
            // No book was ever made. An earlier version may have paired phones when it left a roster, or an E2EE identity without
            // one (it never wrote a listing): the relay's first listing may name a phone that roster lacks. Neither: a new install,
            // which no listing adds a device to; that is written now, before an identity exists to say otherwise.
            None if !made && !damaged => {
                let paired_before = earlier || read_raw(lane, &dir.join(E2EE_FILE))?.is_some();
                roster.made_book(!paired_before)
            }
            // Damaged, or gone once one was made (or from beside a damaged roster).
            _ => DeviceBook { listed: true, repair_required: true, unpaired: roster.named(), ..DeviceBook::default() },
        };
        roster.state.repair_required |= roster.book.repair_required;
        let owed = roster.owed_revocations();
        roster.owe(Some(owed.iter().map(String::as_str).collect::<Vec<_>>().as_slice()));
        let owing = !owed.is_empty();
        roster.state.pending_revokes.extend(owed);
        if taken_in {
            roster.write_taken_in(lane)?;
        } else if damaged || owing || roster.state.repair_required != roster.book.repair_required {
            let before = roster.saved();
            roster.persist(lane, before)?;
        }
        if !made {
            put(lane, &made_path, b"1")?;
        }
        for id in roster.state.pending_revokes.clone() {
            roster.issue(&id);
        }
        Ok(roster)
    }

    /// Every credential the roster names: listed, holding a controller key, or with its unpair queued.
    fn named(&self) -> BTreeSet<String> {
        ids(&self.state.clients).into_iter().chain(self.state.controller_keys.keys().cloned()).chain(self.state.pending_revokes.iter().cloned()).collect()
    }

    /// The credentials the book holds unpaired whose revocation the roster does not queue though it still lists them or holds their
    /// controller key: an unpair whose roster write failed after the book's (or one the relay keeps listing after it confirmed it).
    /// One approved again since is left to its confirmation; while the pairing reset is due, the reset revokes them all.
    fn owed_revocations(&self) -> Vec<String> {
        if self.state.repair_required {
            return Vec::new();
        }
        let held: BTreeSet<&String> = self.state.clients.iter().map(|client| &client.id).chain(self.state.controller_keys.keys()).collect();
        held.into_iter()
            .filter(|id| self.book.unpaired.contains(*id) && !self.book.approvals.contains_key(*id) && !self.state.pending_revokes.contains(id))
            .cloned()
            .collect()
    }

    /// The credentials an earlier version's roster holds as paired: listed or holding a controller key, its unpair not queued.
    fn kept(&self) -> BTreeSet<String> {
        let queued = |id: &String| self.state.pending_revokes.contains(id);
        ids(&self.state.clients).into_iter().chain(self.state.controller_keys.keys().cloned()).filter(|id| !queued(id)).collect()
    }

    /// A book of the devices the roster holds as paired ([`Self::kept`]).
    fn made_book(&self, listed: bool) -> DeviceBook {
        let mut book = DeviceBook { listed, ..DeviceBook::default() };
        for id in self.kept() {
            book.take_in(&id);
        }
        book
    }

    /// The book once an earlier version rewrote the roster (a rollback, then this version again). That version records nothing of
    /// an unpair once its relay confirms it: the device is gone from its roster. So a credential the book holds as paired that the
    /// roster no longer holds as paired ([`Self::kept`]) was unpaired meanwhile, and is unpaired here too (a device its relay left
    /// out of that version's last listing, with no controller key, is taken for one: no file tells the two apart). One the roster
    /// holds as paired that the book neither holds nor unpaired was paired meanwhile, and is taken in as a device paired before
    /// device keys, unless the pairing reset is due (a book made in place of a lost one: it pairs nothing). A key bound before stays
    /// bound, and nothing the book unpaired comes back. Taken in once: the book written after it names this roster
    /// ([`DeviceBook::rosters`]).
    fn reconciled(&self, mut book: DeviceBook) -> DeviceBook {
        let kept = self.kept();
        let paired: Vec<String> = book.unbound.iter().chain(book.committed.keys()).chain(book.keys.keys()).cloned().collect();
        for gone in paired.into_iter().filter(|id| !kept.contains(id)) {
            book.forget(&gone);
            book.unpaired.insert(gone);
        }
        if !book.repair_required {
            for id in &kept {
                if !book.unpaired.contains(id) && !book.holds(id) {
                    book.take_in(id);
                }
            }
        }
        book
    }

    /// The credential is no longer a paired device: its key, if it had one, is forgotten with it, and the book keeps it unpaired.
    fn forget_device(&mut self, client_id: &str) {
        self.book.forget(client_id);
        self.book.unpaired.insert(client_id.to_owned());
    }

    fn saved(&self) -> Saved {
        Saved { state: self.state.clone(), book: self.book.clone(), revocations: self.revocations.clone() }
    }

    /// Writes what changed since `before`: the book first, then the roster. A failed write leaves in memory what is on disk: nothing
    /// of the change when the book was not written, the book's part of it alone when the roster was not.
    fn persist<L: WriteLane>(&mut self, lane: &InLane<L>, before: Saved) -> Result<(), SecretError> {
        match self.write(lane, before.book) {
            Ok(()) => Ok(()),
            Err(Unwritten::Book(error) | Unwritten::Roster(error)) => {
                self.state = before.state;
                self.revocations = before.revocations;
                Err(error)
            }
        }
    }

    /// The book (put back to `before` when it is not written), naming the roster on disk and the one about to be written and holding
    /// the reset as due if the roster does, then that roster. Whichever of the two is on disk after, a load finds in the book alone
    /// what to trust. Both are this version's (a load leaves none other on disk: [`Self::write_taken_in`]), whose bytes an earlier
    /// version never writes, so a roster it writes later is never taken for one of them.
    fn write<L: WriteLane>(&mut self, lane: &InLane<L>, before: DeviceBook) -> Result<(), Unwritten> {
        self.state.device_book = true;
        let bytes = serde_json::to_vec(&self.state).unwrap_or_default();
        let next = digest(&bytes);
        self.book.rosters = [self.disk.clone(), next.clone()].into_iter().filter(|known| !known.is_empty()).collect();
        self.book.repair_required = self.state.repair_required;
        self.persist_book(lane, before).map_err(Unwritten::Book)?;
        put(lane, &self.path, &bytes).map_err(Unwritten::Roster)?;
        self.disk = next;
        Ok(())
    }

    /// A book a load made from the roster on disk (an upgrade, a rollback's roster taken in, a book lost) is written after the roster,
    /// naming that roster alone. The roster on disk may be an earlier version's, whose bytes that version can write again later: a
    /// book naming it would take that later file for one it has taken in. Written first, the roster is this version's, and holds as
    /// paired what the roster read held: a load after the roster and before the book makes the same book from it.
    fn write_taken_in<L: WriteLane>(&mut self, lane: &InLane<L>) -> Result<(), SecretError> {
        self.state.device_book = true;
        self.book.repair_required = self.state.repair_required;
        let bytes = serde_json::to_vec(&self.state).unwrap_or_default();
        put(lane, &self.path, &bytes)?;
        self.disk = digest(&bytes);
        self.book.rosters = BTreeSet::from([self.disk.clone()]);
        put(lane, &self.book_path, &serde_json::to_vec(&self.book).unwrap_or_default())
    }

    /// Writes a change of the book alone, made since `before`; a failed write puts the book back.
    fn persist_book<L: WriteLane>(&mut self, lane: &InLane<L>, before: DeviceBook) -> Result<(), SecretError> {
        if let Err(error) = put(lane, &self.book_path, &serde_json::to_vec(&self.book).unwrap_or_default()) {
            self.book = before;
            return Err(error);
        }
        Ok(())
    }

    fn issue(&mut self, client_id: &str) {
        self.last_revocation += 1;
        self.revocations.insert(client_id.to_owned(), self.last_revocation);
    }

    /// Owes the access keys of `ids` in memory; past the cap the revocations become unknown.
    fn owe(&mut self, ids: Option<&[&str]>) {
        let keys: Vec<String> = match ids {
            None => self.state.controller_keys.values().cloned().collect(),
            Some(ids) => ids.iter().filter_map(|id| self.state.controller_keys.get(*id).cloned()).collect(),
        };
        for key in keys {
            if self.state.owed_access_keys.contains(&key) {
                continue;
            }
            if self.state.owed_access_keys.len() >= MAX_OWED_KEYS {
                self.state.owed_access_unknown += 1;
            } else {
                self.state.owed_access_keys.push(key);
            }
        }
    }

    /// The paired-device list: every credential a hello can be taken for (the book's, whatever the relay lists) and every one whose
    /// unpair is queued (`pending_removal`), named as the relay last listed it; one the relay does not list has an empty name. A
    /// credential the relay lists that is not paired here is not shown: it has no access. Off: what the relay last listed, as 1.5.5.
    pub fn list(&self) -> Vec<ClientInfo> {
        if let Some(plain) = &self.plain {
            return plain.list().into_iter().map(from_1_5_5).collect();
        }
        let pending = |id: &str| self.state.pending_revokes.iter().any(|queued| queued == id);
        let shown = |id: &str| pending(id) || !matches!(self.device_check(id), DeviceCheck::Unpaired | DeviceCheck::NotListedYet);
        let row = |client: &ClientInfo| ClientInfo { pending_removal: pending(&client.id), ..client.clone() };
        let mut rows: Vec<ClientInfo> = self.state.clients.iter().filter(|client| shown(&client.id)).map(row).collect();
        let listed = ids(&rows);
        let held = self.book.unbound.iter().chain(self.book.committed.keys()).chain(self.book.keys.keys()).chain(&self.state.pending_revokes);
        let unlisted: BTreeSet<&String> = held.filter(|id| !listed.contains(*id)).collect();
        rows.extend(unlisted.into_iter().map(|id| ClientInfo {
            id: id.clone(),
            name: String::new(),
            platform: String::new(),
            browser: String::new(),
            created_at: 0,
            last_seen_at: 0,
            online: false,
            pending_removal: pending(id),
        }));
        rows
    }

    /// What the paired-device list shows of each paired device's key; nothing with device keys off.
    pub fn security(&self) -> BTreeMap<String, DeviceSecurity> {
        if self.plain.is_some() {
            return BTreeMap::new();
        }
        let refused = |id: &str| self.book.refused.get(id).map(|refusal| refusal.at);
        let secured = |id: &str, at: i64| DeviceSecurity { state: "secured", secured_at: (at > 0).then_some(at), refused_at: refused(id) };
        let bound = self.book.keys.iter().map(|(id, bound)| (id.clone(), secured(id, bound.bound_at)));
        let committed = self.book.committed.iter().map(|(id, at)| (id.clone(), secured(id, *at)));
        let open = self.book.unbound.iter().map(|id| (id.clone(), DeviceSecurity { state: "open", secured_at: None, refused_at: refused(id) }));
        bound.chain(committed).chain(open).collect()
    }

    pub fn pending(&self) -> Vec<String> {
        if let Some(plain) = &self.plain {
            return plain.pending();
        }
        self.state.pending_revokes.clone()
    }

    pub fn revocation(&self, client_id: &str) -> Option<u64> {
        if let Some(plain) = &self.plain {
            return plain.revocation(client_id);
        }
        self.revocations.get(client_id).copied()
    }

    pub fn repair_required(&self) -> bool {
        if let Some(plain) = &self.plain {
            return plain.repair_required();
        }
        self.state.repair_required
    }

    /// Records what the relay reported; an unchanged list is not rewritten. The first listing after the device book was made from
    /// an earlier version's roster adds the devices it names that the book neither holds nor unpaired (a roster that version never
    /// got to write): the relay's word is taken this once, and those devices are returned, with the error when the write failed
    /// after the book took them in. From then on a listing adds no device: only an approval on this PC that its phone confirms does.
    /// Off: the listing is kept as 1.5.5 keeps it, and no device is taken in.
    pub fn remember<L: WriteLane>(&mut self, lane: &InLane<L>, clients: &[ClientInfo]) -> Result<Vec<String>, NotWritten> {
        if let Some(plain) = &mut self.plain {
            let rows: Vec<v1_5_5::ClientInfo> = clients.iter().map(to_1_5_5).collect();
            return plain.remember(lane, &rows).map(|()| Vec::new()).map_err(|error| NotWritten { taken: Vec::new(), error });
        }
        let next: Vec<ClientInfo> = clients.iter().filter_map(normalized).collect();
        let first = !self.book.listed;
        if next == self.state.clients && !first {
            return Ok(Vec::new());
        }
        let before = self.saved();
        let mut taken = Vec::new();
        if first {
            for row in &next {
                if !self.state.pending_revokes.contains(&row.id)
                    && !self.book.unpaired.contains(&row.id)
                    && !self.book.holds(&row.id)
                    && self.book.take_in(&row.id)
                {
                    taken.push(row.id.clone());
                }
            }
            self.book.listed = true;
        }
        self.state.clients = next;
        match self.persist(lane, before) {
            Ok(()) => Ok(taken),
            Err(error) => Err(NotWritten { taken: if self.book.listed { taken } else { Vec::new() }, error }),
        }
    }

    /// How the phone the relay names by `credential` is taken. An approval not confirmed yet comes before an unpair: only the phone
    /// that opened the approval can confirm it. Off: as 1.5.5 took it, refused for naming no credential or one whose unpair is
    /// queued, taken on the pairing secret otherwise.
    pub fn device_check(&self, credential: &str) -> DeviceCheck {
        if credential.is_empty() {
            return DeviceCheck::Unpaired;
        }
        if let Some(plain) = &self.plain {
            return if plain.pending().iter().any(|id| id == credential) { DeviceCheck::Unpaired } else { DeviceCheck::Unbound };
        }
        if let Some(digests) = self.book.approvals.get(credential) {
            return DeviceCheck::Approved(digests.clone());
        }
        if self.state.pending_revokes.iter().any(|id| id == credential) || self.book.unpaired.contains(credential) {
            return DeviceCheck::Unpaired;
        }
        if let Some(bound) = self.book.keys.get(credential) {
            return DeviceCheck::Bound(bound.key.clone());
        }
        if self.book.committed.contains_key(credential) {
            DeviceCheck::Committed
        } else if self.book.unbound.contains(credential) {
            DeviceCheck::Unbound
        } else if self.book.listed {
            DeviceCheck::Unpaired
        } else {
            DeviceCheck::NotListedYet
        }
    }

    /// Binds `key` to `credential`, a paired device whose handshake it signed, at `now`: once, and for good (until an unpair). For a
    /// credential approved here this is the confirmation (the caller checked the hello presented its approval secret): it becomes a
    /// paired device, and an unpair of it still queued is withdrawn first, so that a failed write leaves it approved, never bound
    /// with its revocation still due. A key the credential does not take (another is bound, or it was approved for another) is
    /// refused, and recorded if it can be. A failed write leaves the credential as it was. Off, nothing is bound: no challenge offers
    /// a key, and a hello presenting one is not taken.
    pub fn bind_device<L: WriteLane>(&mut self, lane: &InLane<L>, credential: &str, key: &str, now: i64) -> Result<Binding, SecretError> {
        if self.plain.is_some() {
            return Ok(Binding::Refused);
        }
        let own = device_key_id(key).as_deref() == Some(credential);
        let earlier = match self.device_check(credential) {
            DeviceCheck::Bound(bound) if bound == key => return Ok(Binding::Bound),
            DeviceCheck::Committed | DeviceCheck::Approved(_) if own => false,
            DeviceCheck::Bound(_) | DeviceCheck::Committed | DeviceCheck::Approved(_) => {
                return Ok(Binding::Taken { recorded: self.refuse_device(lane, credential, Some(key), now).is_ok() });
            }
            DeviceCheck::Unbound => true,
            DeviceCheck::Unpaired | DeviceCheck::NotListedYet => return Ok(Binding::Refused),
        };
        if self.book.approvals.contains_key(credential) && self.state.pending_revokes.iter().any(|id| id == credential) {
            let before = self.saved();
            self.revocations.remove(credential);
            self.state.pending_revokes.retain(|id| id != credential);
            self.persist(lane, before)?;
        }
        let before = self.book.clone();
        self.book.unbound.remove(credential);
        self.book.committed.remove(credential);
        self.book.approvals.remove(credential);
        self.book.unpaired.remove(credential);
        self.book.keys.insert(credential.to_owned(), BoundKey { key: key.to_owned(), bound_at: now });
        self.persist_book(lane, before)?;
        Ok(Binding::Secured { earlier })
    }

    /// Records that a hello proving the pairing secret was refused as `credential` at `now`: one signed with `key`, which the
    /// credential does not take, or (`None`) one without the device key it takes. Off, nothing is recorded.
    pub fn refuse_device<L: WriteLane>(&mut self, lane: &InLane<L>, credential: &str, key: Option<&str>, now: i64) -> Result<(), SecretError> {
        if self.plain.is_some() {
            return Ok(());
        }
        let before = self.book.clone();
        let key_id = key.and_then(device_key_id).unwrap_or_default();
        self.book.refused.insert(credential.to_owned(), Refusal { key_id, at: now });
        self.persist_book(lane, before)
    }

    /// Queues the revocation for the next relay leg; the access key is owed and the device forgotten in the same write. The unpair is
    /// in force once the book holds it: when the roster after it cannot be written, the revocation stays queued and the key owed in
    /// memory, and a start queues both again from the book ([`Self::owed_revocations`]). A book not written changes nothing. Off: as
    /// 1.5.5 queues it.
    pub fn queue_revoke<L: WriteLane>(&mut self, lane: &InLane<L>, client_id: &str) -> Result<(), SecretError> {
        if let Some(plain) = &mut self.plain {
            return plain.queue_revoke(lane, client_id);
        }
        let before = self.saved();
        self.owe(Some(&[client_id]));
        self.forget_device(client_id);
        if !self.state.pending_revokes.iter().any(|id| id == client_id) {
            self.state.pending_revokes.push(client_id.to_owned());
            self.issue(client_id);
        }
        match self.write(lane, before.book) {
            Ok(()) | Err(Unwritten::Roster(_)) => Ok(()),
            Err(Unwritten::Book(error)) => {
                self.state = before.state;
                self.revocations = before.revocations;
                Err(error)
            }
        }
    }

    /// The relay confirmed the revocation sent for `revocation`; a newer one stays queued.
    pub fn applied<L: WriteLane>(&mut self, lane: &InLane<L>, client_id: &str, revocation: u64) -> Result<(), SecretError> {
        if let Some(plain) = &mut self.plain {
            return plain.applied(lane, client_id, revocation);
        }
        let before = self.saved();
        if self.revocations.get(client_id) != Some(&revocation) {
            return self.persist(lane, before);
        }
        self.revocations.remove(client_id);
        self.owe(Some(&[client_id]));
        self.forget_device(client_id);
        self.state.clients.retain(|client| client.id != client_id);
        self.state.pending_revokes.retain(|id| id != client_id);
        self.state.controller_keys.remove(client_id);
        self.persist(lane, before)
    }

    /// The user approved a claim for `client_id` at `now`, the approval secret sealed to its claimant kept as `digest`. The approval
    /// is written before it is sent. A credential that is a paired device already stays as it is taken. Any other is approved: it
    /// becomes a paired device (taken back from an unpair) only when a hello signed with the key whose id it is presents that secret
    /// ([`Self::bind_device`]), so an id the relay put in another phone's claim gains nothing from the approval. Off, nothing is
    /// recorded: [`Self::repaired`] is what an approval does.
    pub fn approved<L: WriteLane>(&mut self, lane: &InLane<L>, client_id: &str, digest: &str, now: i64) -> Result<(), SecretError> {
        if self.plain.is_some() {
            return Ok(());
        }
        if matches!(self.device_check(client_id), DeviceCheck::Unbound | DeviceCheck::Committed | DeviceCheck::Bound(_)) {
            return Ok(());
        }
        let before = self.book.clone();
        self.book.committed.entry(client_id.to_owned()).or_insert(now);
        self.book.approvals.entry(client_id.to_owned()).or_default().push(digest.to_owned());
        self.persist_book(lane, before)
    }

    /// With device keys off, the device was approved again: a revocation still queued for it no longer applies, as 1.5.5 had it. On,
    /// nothing: an approval takes a device back from an unpair only once its phone confirms it ([`Self::bind_device`]).
    pub fn repaired<L: WriteLane>(&mut self, lane: &InLane<L>, client_id: &str) -> Result<(), SecretError> {
        match &mut self.plain {
            Some(plain) => plain.repaired(lane, client_id),
            None => Ok(()),
        }
    }

    /// The device identity changed: nothing earlier applies, and damage is answered. Every
    /// mapped controller key is owed first. No device is paired any more, whatever the relay lists: each one the PC knew is kept
    /// unpaired, so that no earlier version's roster gives one back either. Off: as 1.5.5 clears it.
    pub fn clear<L: WriteLane>(&mut self, lane: &InLane<L>) -> Result<(), SecretError> {
        if let Some(plain) = &mut self.plain {
            return plain.clear(lane);
        }
        let before = self.saved();
        self.revocations.clear();
        self.owe(None);
        let known = [&self.book.unbound, &self.book.unpaired, &self.named()]
            .into_iter()
            .flatten()
            .chain(self.book.committed.keys())
            .chain(self.book.keys.keys())
            .cloned()
            .collect();
        self.state = Stored {
            owed_access_keys: std::mem::take(&mut self.state.owed_access_keys),
            owed_access_unknown: self.state.owed_access_unknown,
            ..Stored::default()
        };
        self.book = DeviceBook { listed: true, unpaired: known, ..DeviceBook::default() };
        self.persist(lane, before)
    }

    pub fn owed_access(&self) -> OwedAccess {
        if let Some(plain) = &self.plain {
            let v1_5_5::OwedAccess { keys, unknown } = plain.owed_access();
            return OwedAccess { keys, unknown };
        }
        OwedAccess { keys: self.state.owed_access_keys.clone(), unknown: self.state.owed_access_unknown }
    }

    /// Takes over revocations another store owed (the desktop's old pending-revokes file): the keys join the owed
    /// access; past the cap, or with `unknown`, the revocations count as unknown (at least 1, so folding the same
    /// record twice owes nothing twice). Nothing is written when all of it is held already; a failed write keeps
    /// the state as it was.
    pub fn owe_access<L: WriteLane>(&mut self, lane: &InLane<L>, keys: &[String], unknown: bool) -> Result<(), SecretError> {
        if let Some(plain) = &mut self.plain {
            return plain.owe_access(lane, keys, unknown);
        }
        let before = self.saved();
        let mut lost = unknown;
        for key in keys {
            if self.state.owed_access_keys.contains(key) {
                continue;
            }
            if self.state.owed_access_keys.len() >= MAX_OWED_KEYS {
                lost = true;
            } else {
                self.state.owed_access_keys.push(key.clone());
            }
        }
        if lost && self.state.owed_access_unknown == 0 {
            self.state.owed_access_unknown = 1;
        }
        if (&before.state.owed_access_keys, before.state.owed_access_unknown) == (&self.state.owed_access_keys, self.state.owed_access_unknown) {
            return Ok(());
        }
        self.persist(lane, before)
    }

    /// The desktop app holds `keys` (and the `unknown` it read) durably now.
    pub fn settle_owed_access<L: WriteLane>(&mut self, lane: &InLane<L>, keys: &[String], unknown: u64) -> Result<(), SecretError> {
        if let Some(plain) = &mut self.plain {
            return plain.settle_owed_access(lane, keys, unknown);
        }
        let left: Vec<String> = self.state.owed_access_keys.iter().filter(|key| !keys.contains(key)).cloned().collect();
        let resolved = unknown > 0 && self.state.owed_access_unknown == unknown;
        if left.len() == self.state.owed_access_keys.len() && !resolved {
            return Ok(());
        }
        let before = self.saved();
        self.state.owed_access_keys = left;
        if resolved {
            self.state.owed_access_unknown = 0;
        }
        self.persist(lane, before)
    }

    pub fn controller_keys(&self) -> Vec<ControllerKeyRecord> {
        if let Some(plain) = &self.plain {
            return plain
                .controller_keys()
                .into_iter()
                .map(|v1_5_5::ControllerKeyRecord { client_id, public_key, unpaired }| ControllerKeyRecord { client_id, public_key, unpaired })
                .collect();
        }
        self.state
            .controller_keys
            .iter()
            .map(|(client_id, public_key)| ControllerKeyRecord {
                client_id: client_id.clone(),
                public_key: public_key.clone(),
                unpaired: self.state.pending_revokes.contains(client_id),
            })
            .collect()
    }

    /// Keeps the key a paired device delivered. A different earlier key is replaced and owed a
    /// revoke in the same write; a failed write keeps both as they were.
    pub fn set_controller_key<L: WriteLane>(&mut self, lane: &InLane<L>, client_id: &str, public_key: &str) -> Result<(), SecretError> {
        if let Some(plain) = &mut self.plain {
            return plain.set_controller_key(lane, client_id, public_key);
        }
        let previous = self.state.controller_keys.get(client_id).cloned();
        if previous.as_deref() == Some(public_key) {
            return Ok(());
        }
        let before = self.saved();
        if previous.is_some() {
            self.owe(Some(&[client_id]));
        }
        self.state.controller_keys.insert(client_id.to_owned(), public_key.to_owned());
        self.persist(lane, before)
    }
}

#[cfg(test)]
#[path = "roster_tests.rs"]
mod tests;
