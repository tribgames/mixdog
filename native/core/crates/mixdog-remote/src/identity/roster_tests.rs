//! The device book across process death and failed writes at each write of each operation that persists (the kill matrix), and
//! across sequences of listings, rollbacks to 1.5.5 (its own roster code listing, pairing and unpairing), upgrades and book loss.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use mixdog_rt::{CancellationToken, DurabilityIo, InLane, LaneToken};

use self::faults::Mode;
use super::{ClientInfo, DeviceCheck, Roster};
use crate::identity::roster_1_5_5 as v1_5_5;

/// Writes of the book, the roster and the mark made to fail on purpose ([`super::put`]).
pub mod faults {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use crate::identity::secret::SecretError;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Mode {
        /// The process ends once the planned writes landed: no write after them does.
        Die,
        /// The one write after the planned ones fails; those after it land.
        Fail,
    }

    struct Plan {
        ok: usize,
        mode: Mode,
        seen: usize,
    }

    static PLANS: Mutex<BTreeMap<PathBuf, Plan>> = Mutex::new(BTreeMap::new());

    /// From now on, of the writes into `dir`, the first `ok` land and then `mode` applies.
    pub fn plan(dir: &Path, ok: usize, mode: Mode) {
        PLANS.lock().unwrap().insert(dir.to_owned(), Plan { ok, mode, seen: 0 });
    }

    /// Ends the plan for `dir`: how many writes it saw.
    pub fn end(dir: &Path) -> usize {
        PLANS.lock().unwrap().remove(dir).map_or(0, |plan| plan.seen)
    }

    pub fn check(path: &Path) -> Result<(), SecretError> {
        let mut plans = PLANS.lock().unwrap();
        let Some(plan) = path.parent().and_then(|dir| plans.get_mut(dir)) else { return Ok(()) };
        plan.seen += 1;
        let refused = match plan.mode {
            Mode::Die => plan.seen > plan.ok,
            Mode::Fail => plan.seen == plan.ok + 1,
        };
        if refused { Err(SecretError::Io(std::io::Error::other("injected write failure"))) } else { Ok(()) }
    }
}

type Lane = InLane<DurabilityIo>;

fn on_lane<R: Send + 'static>(job: impl FnOnce(&Lane) -> R + Send + 'static) -> R {
    let out = Arc::new(Mutex::new(None));
    let slot = out.clone();
    mixdog_rt::testing::tokens()
        .durability_io
        .submit(&CancellationToken::new(), move |lane| {
            *slot.lock().unwrap() = Some(job(lane));
        })
        .unwrap();
    out.lock().unwrap().take().unwrap()
}

fn row(id: &str) -> ClientInfo {
    ClientInfo {
        id: id.into(),
        name: String::new(),
        platform: String::new(),
        browser: String::new(),
        created_at: 0,
        last_seen_at: 0,
        online: false,
        pending_removal: false,
    }
}

fn rows(ids: &[String]) -> Vec<ClientInfo> {
    ids.iter().map(|id| row(id)).collect()
}

/// [`rows`] as 1.5.5 takes them.
fn old_rows(ids: &[String]) -> Vec<v1_5_5::ClientInfo> {
    ids.iter()
        .map(|id| v1_5_5::ClientInfo {
            id: id.clone(),
            name: String::new(),
            platform: String::new(),
            browser: String::new(),
            created_at: 0,
            last_seen_at: 0,
            online: false,
            pending_removal: false,
        })
        .collect()
}

/// 1.5.5 taking in its relay's listing of `listed`.
fn old_list(lane: &Lane, dir: &Path, listed: &[String]) {
    v1_5_5::Roster::load(lane, dir).unwrap().remember(lane, &old_rows(listed)).unwrap();
}

/// 1.5.5 unpairing `id`, its relay confirming it.
fn old_unpair(lane: &Lane, dir: &Path, id: &str) {
    let mut roster = v1_5_5::Roster::load(lane, dir).unwrap();
    roster.queue_revoke(lane, id).unwrap();
    let revocation = roster.revocation(id).unwrap();
    roster.applied(lane, id, revocation).unwrap();
}

/// The roster with device keys on: the code kept for the version that ships them.
fn keyed(lane: &Lane, dir: &Path) -> Result<Roster, crate::identity::SecretError> {
    Roster::load_with(lane, dir, true)
}

fn trusted(check: &DeviceCheck) -> bool {
    matches!(check, DeviceCheck::Unbound | DeviceCheck::Committed | DeviceCheck::Bound(_) | DeviceCheck::Approved(_))
}

/// How each of `ids` is taken, and whether the pairing reset is due.
type Trust = (Vec<(String, DeviceCheck)>, bool);

fn trust(roster: &Roster, ids: &[String]) -> Trust {
    (ids.iter().map(|id| (id.clone(), roster.device_check(id))).collect(), roster.repair_required())
}

fn loaded(lane: &Lane, dir: &Path, ids: &[String]) -> Trust {
    trust(&keyed(lane, dir).unwrap(), ids)
}

fn key() -> String {
    crate::e2ee::generate_claim_key_pair().public_key
}

/// A device key and the credential id it is approved under.
fn device_key() -> (String, String) {
    let key = key();
    let id = crate::e2ee::device_key_id(&key).unwrap();
    (key, id)
}

fn id(n: u32) -> String {
    format!("{n:08x}")
}

/// For each write `op` makes on the roster `setup` leaves, the process ending after it and that write failing: the next load finds
/// the devices as they were before `op` or as `op` left them, never anything else, and a failed write leaves memory as that load.
fn matrix_op(lane: &Lane, name: &str, ids: &[String], setup: &dyn Fn(&Lane, &Path), op: &dyn Fn(&mut Roster, &Lane)) {
    let fresh = || {
        let dir = tempfile::tempdir().unwrap();
        setup(lane, dir.path());
        dir
    };
    let base = fresh();
    faults::plan(base.path(), usize::MAX, Mode::Die);
    let pre = trust(&keyed(lane, base.path()).unwrap(), ids);
    assert_eq!(faults::end(base.path()), 0, "{name}: the setup's load writes nothing");

    let whole = fresh();
    let mut roster = keyed(lane, whole.path()).unwrap();
    faults::plan(whole.path(), usize::MAX, Mode::Die);
    op(&mut roster, lane);
    let writes = faults::end(whole.path());
    let post = trust(&roster, ids);
    assert!(writes > 0, "{name}: writes");
    assert_eq!(loaded(lane, whole.path(), ids), post, "{name}: what it did is on disk");

    for ok in 0..writes {
        for mode in [Mode::Die, Mode::Fail] {
            let dir = fresh();
            let mut roster = keyed(lane, dir.path()).unwrap();
            faults::plan(dir.path(), ok, mode);
            op(&mut roster, lane);
            faults::end(dir.path());
            let disk = loaded(lane, dir.path(), ids);
            assert!(disk == pre || disk == post, "{name}: {mode:?} after {ok} of {writes} writes: {disk:?}\nbefore: {pre:?}\nafter: {post:?}");
            if mode == Mode::Fail {
                assert_eq!(trust(&roster, ids), disk, "{name}: the write after {ok} failed: memory says what the disk says");
            }
        }
    }
}

/// For each write a load of what `setup` leaves makes, the process ending after it and that write failing: the next load finds
/// what an uninterrupted load finds.
fn matrix_load(lane: &Lane, name: &str, ids: &[String], setup: &dyn Fn(&Lane, &Path)) {
    let fresh = || {
        let dir = tempfile::tempdir().unwrap();
        setup(lane, dir.path());
        dir
    };
    let whole = fresh();
    faults::plan(whole.path(), usize::MAX, Mode::Die);
    let post = trust(&keyed(lane, whole.path()).unwrap(), ids);
    let writes = faults::end(whole.path());
    assert!(writes > 0, "{name}: writes");
    assert_eq!(loaded(lane, whole.path(), ids), post, "{name}: loads again the same");
    for ok in 0..writes {
        for mode in [Mode::Die, Mode::Fail] {
            let dir = fresh();
            faults::plan(dir.path(), ok, mode);
            let _ = keyed(lane, dir.path());
            faults::end(dir.path());
            assert_eq!(loaded(lane, dir.path(), ids), post, "{name}: {mode:?} after {ok} of {writes} writes");
        }
    }
}

/// The process ending, or a write failing, at each write of each operation that persists the device book or the roster, followed
/// by a load: an operation is found done or not done, never half; a load interrupted anywhere (an upgrade, a rollback taken in, a
/// lost or damaged book, a damaged roster, an unpair whose roster was not written) is found as if it had not been. So a bound
/// credential is never found unbound, an unpaired one never paired, and a reset once due stays due until it is done.
#[test]
fn every_write_of_every_operation_can_be_cut_short() {
    on_lane(|lane| {
        let (x, y, z, w, n, s) = (id(1), id(2), id(3), id(4), id(5), id(6));
        let (x_key, v_key, y_key) = (key(), key(), key());
        let v = id(7);
        let (a_key, a) = device_key();
        let (b_key, b) = device_key();
        let (_, a_digest) = crate::e2ee::approval_secret();
        let (_, b_digest) = crate::e2ee::approval_secret();
        let ids: Vec<String> = [&x, &y, &z, &w, &n, &s, &v, &a, &b].into_iter().cloned().collect();

        // 1.5.5 left its roster: x, y, z, w listed, v holding a controller key.
        let old = {
            let (x, y, z, w, v, v_key) = (x.clone(), y.clone(), z.clone(), w.clone(), v.clone(), v_key.clone());
            move |lane: &Lane, dir: &Path| {
                old_list(lane, dir, &[x.clone(), y.clone(), z.clone(), w.clone()]);
                v1_5_5::Roster::load(lane, dir).unwrap().set_controller_key(lane, &v, &v_key).unwrap();
            }
        };
        // Upgraded: the first listing also named n; x bound, a approved, z unpaired, b unpaired with its revocation queued and then
        // approved again.
        let base = {
            let old = old.clone();
            let (x, y, z, w, n, a, b, x_key, a_digest, b_digest) =
                (x.clone(), y.clone(), z.clone(), w.clone(), n.clone(), a.clone(), b.clone(), x_key.clone(), a_digest.clone(), b_digest.clone());
            move |lane: &Lane, dir: &Path| {
                old(lane, dir);
                let mut roster = keyed(lane, dir).unwrap();
                roster.remember(lane, &rows(&[x.clone(), y.clone(), z.clone(), w.clone(), n.clone()])).unwrap();
                roster.bind_device(lane, &x, &x_key, 1).unwrap();
                roster.approved(lane, &a, &a_digest, 2).unwrap();
                roster.queue_revoke(lane, &z).unwrap();
                let revocation = roster.revocation(&z).unwrap();
                roster.applied(lane, &z, revocation).unwrap();
                roster.queue_revoke(lane, &b).unwrap();
                roster.approved(lane, &b, &b_digest, 3).unwrap();
            }
        };
        // Rolled back: 1.5.5 unpaired w and its relay listed s, which it paired.
        let rolled = {
            let base = base.clone();
            let (x, y, n, w, s) = (x.clone(), y.clone(), n.clone(), w.clone(), s.clone());
            move |lane: &Lane, dir: &Path| {
                base(lane, dir);
                old_unpair(lane, dir, &w);
                old_list(lane, dir, &[x.clone(), y.clone(), n.clone(), s.clone()]);
            }
        };

        matrix_load(lane, "upgrade", &ids, &old);
        matrix_load(lane, "rollback taken in", &ids, &rolled);
        let lost = {
            let rolled = rolled.clone();
            move |lane: &Lane, dir: &Path| {
                rolled(lane, dir);
                std::fs::remove_file(dir.join("devices.json")).unwrap();
            }
        };
        matrix_load(lane, "book lost after a rollback", &ids, &lost);
        let emptied = {
            let base = base.clone();
            move |lane: &Lane, dir: &Path| {
                base(lane, dir);
                std::fs::write(dir.join("devices.json"), b"{}").unwrap();
            }
        };
        matrix_load(lane, "book left empty", &ids, &emptied);
        let torn = {
            let base = base.clone();
            move |lane: &Lane, dir: &Path| {
                base(lane, dir);
                std::fs::write(dir.join("clients.json"), b"{ torn").unwrap();
            }
        };
        matrix_load(lane, "roster damaged", &ids, &torn);
        let unwritten = {
            let base = base.clone();
            let y = y.clone();
            move |lane: &Lane, dir: &Path| {
                base(lane, dir);
                let mut roster = keyed(lane, dir).unwrap();
                faults::plan(dir, 1, Mode::Fail);
                roster.queue_revoke(lane, &y).unwrap();
                faults::end(dir);
            }
        };
        matrix_load(lane, "unpair whose roster was not written", &ids, &unwritten);

        let first = |lane: &Lane, dir: &Path| {
            old(lane, dir);
            keyed(lane, dir).unwrap();
        };
        let listing = rows(&[x.clone(), y.clone(), n.clone()]);
        matrix_op(lane, "first listing", &ids, &first, &|roster, lane| {
            let _ = roster.remember(lane, &listing);
        });
        let later = rows(&[x.clone(), s.clone()]);
        matrix_op(lane, "later listing", &ids, &base, &|roster, lane| {
            let _ = roster.remember(lane, &later);
        });
        matrix_op(lane, "unpair", &ids, &base, &|roster, lane| {
            let _ = roster.queue_revoke(lane, &y);
        });
        let queued = {
            let base = base.clone();
            let y = y.clone();
            move |lane: &Lane, dir: &Path| {
                base(lane, dir);
                keyed(lane, dir).unwrap().queue_revoke(lane, &y).unwrap();
            }
        };
        matrix_op(lane, "unpair confirmed", &ids, &queued, &|roster, lane| {
            let revocation = roster.revocation(&y).unwrap();
            let _ = roster.applied(lane, &y, revocation);
        });
        matrix_op(lane, "binding", &ids, &base, &|roster, lane| {
            let _ = roster.bind_device(lane, &y, &y_key, 9);
        });
        matrix_op(lane, "confirmation withdrawing a queued unpair", &ids, &base, &|roster, lane| {
            let _ = roster.bind_device(lane, &b, &b_key, 9);
        });
        matrix_op(lane, "confirmation", &ids, &base, &|roster, lane| {
            let _ = roster.bind_device(lane, &a, &a_key, 9);
        });
        let (_, again) = crate::e2ee::approval_secret();
        matrix_op(lane, "approval", &ids, &base, &|roster, lane| {
            let _ = roster.approved(lane, &s, &again, 9);
        });
        matrix_op(lane, "refusal", &ids, &base, &|roster, lane| {
            let _ = roster.refuse_device(lane, &x, Some(&y_key), 9);
        });
        matrix_op(lane, "pairing reset", &ids, &base, &|roster, lane| {
            let _ = roster.clear(lane);
        });
        let controller = key();
        matrix_op(lane, "controller key", &ids, &base, &|roster, lane| {
            let _ = roster.set_controller_key(lane, &y, &controller);
        });
        let owed = vec![key()];
        matrix_op(lane, "owed access", &ids, &base, &|roster, lane| {
            let _ = roster.owe_access(lane, &owed, false);
        });
    });
}

/// A lost book found after a rollback is answered by a book that pairs nothing, keeps every credential the roster names unpaired and
/// holds the reset due. When the process ends after either of its two writes, the next start does not take the rollback's roster in
/// as a book's: the device bound before is not opened, and the reset is still due.
#[test]
fn a_lost_book_answered_partway_is_not_made_again_from_the_roster() {
    on_lane(|lane| {
        for ok in 0..2 {
            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path();
            let (x, y, z) = (id(1), id(2), id(3));
            old_list(lane, dir, &[x.clone(), y.clone()]);
            let mut roster = keyed(lane, dir).unwrap();
            roster.remember(lane, &rows(&[x.clone(), y.clone()])).unwrap();
            roster.bind_device(lane, &x, &key(), 1).unwrap();
            old_list(lane, dir, &[x.clone(), y.clone(), z.clone()]);
            std::fs::remove_file(dir.join("devices.json")).unwrap();
            faults::plan(dir, ok, Mode::Die);
            assert!(keyed(lane, dir).is_err(), "the process ends after {ok} writes");
            faults::end(dir);
            let next = keyed(lane, dir).unwrap();
            for id in [&x, &y, &z] {
                assert_eq!(next.device_check(id), DeviceCheck::Unpaired, "{id} after {ok} writes");
            }
            assert!(next.repair_required(), "the reset is still due after {ok} writes");
        }
    });
}

/// A roster 1.5.5 writes after an update is taken in even when its bytes are those of a roster this version took in before (its
/// first, at the upgrade): the device paired here since and removed while rolled back stays removed.
#[test]
fn a_rollback_whose_roster_repeats_an_earlier_one_is_still_taken_in() {
    on_lane(|lane| {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let x = id(1);
        old_list(lane, dir, &[x.clone()]);
        let mut roster = keyed(lane, dir).unwrap();
        let (key, paired) = device_key();
        roster.approved(lane, &paired, &crate::e2ee::approval_secret().1, 1).unwrap();
        roster.bind_device(lane, &paired, &key, 2).unwrap();
        old_list(lane, dir, &[x.clone(), paired.clone()]);
        old_unpair(lane, dir, &paired);
        let again = keyed(lane, dir).unwrap();
        assert_eq!(again.device_check(&paired), DeviceCheck::Unpaired, "removed while rolled back");
        assert_eq!(again.device_check(&x), DeviceCheck::Unbound);
    });
}

/// A device only the upgrade's first listing named, which a later listing here left out, then listed by 1.5.5 after a rollback and
/// removed there, is unpaired once this version runs again: 1.5.5's last roster no longer holds it.
#[test]
fn a_device_removed_while_rolled_back_stays_removed_whatever_this_version_last_listed() {
    on_lane(|lane| {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let (x, late) = (id(1), id(2));
        old_list(lane, dir, &[x.clone()]);
        let mut roster = keyed(lane, dir).unwrap();
        roster.remember(lane, &rows(&[x.clone(), late.clone()])).unwrap();
        roster.remember(lane, &rows(&[x.clone()])).unwrap();
        assert_eq!(roster.device_check(&late), DeviceCheck::Unbound, "kept though the relay left it out");
        old_list(lane, dir, &[x.clone(), late.clone()]);
        old_unpair(lane, dir, &late);
        let again = keyed(lane, dir).unwrap();
        assert_eq!(again.device_check(&late), DeviceCheck::Unpaired, "removed while rolled back");
        assert_eq!(again.device_check(&x), DeviceCheck::Unbound, "the other device is kept");
    });
}

/// A small deterministic generator for the sequences below.
struct Draw(u64);

impl Draw {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    fn pick(&mut self, from: &BTreeSet<String>) -> Option<String> {
        (!from.is_empty()).then(|| from.iter().nth(self.next(from.len())).unwrap().clone())
    }

    /// Some of `from`: a relay's listing that may leave devices out.
    fn some(&mut self, from: &BTreeSet<String>) -> Vec<String> {
        from.iter().filter(|_| self.next(4) != 0).cloned().collect()
    }
}

/// What happened to the devices, as the user and the relay know it.
#[derive(Default)]
struct World {
    /// Credentials the relay holds.
    relay: BTreeSet<String>,
    /// Paired, not removed by the user, and not given up to the documented limit below.
    paired: BTreeSet<String>,
    /// Removed by the user, on either version.
    removed: BTreeSet<String>,
    /// Bound to a device key on this version, and still paired.
    bound: BTreeMap<String, String>,
    /// Paired while rolled back.
    paired_back: BTreeSet<String>,
    next: u32,
}

impl World {
    fn fresh_id(&mut self) -> String {
        self.next += 1;
        id(0x100 + self.next)
    }

    fn give_up(&mut self, id: &str) {
        self.paired.remove(id);
        self.bound.remove(id);
    }

    fn remove(&mut self, id: &str) {
        self.give_up(id);
        self.relay.remove(id);
        self.removed.insert(id.to_owned());
    }

    /// No credential the user removed is taken, every bound one takes its key alone, and every paired one is taken (or waits for
    /// the first listing).
    fn check(&self, roster: &Roster, step: &str) {
        for id in &self.removed {
            assert!(!trusted(&roster.device_check(id)), "{step}: removed {id} is taken: {:?}", roster.device_check(id));
        }
        for (id, key) in &self.bound {
            assert_eq!(roster.device_check(id), DeviceCheck::Bound(key.clone()), "{step}: bound {id}");
        }
        for id in &self.paired {
            let check = roster.device_check(id);
            assert!(trusted(&check) || check == DeviceCheck::NotListedYet, "{step}: paired {id} is locked out: {check:?}");
        }
    }
}

/// Sequences of what can happen to a PC's devices: on this version a relay listing that may leave devices out, a device bound, a
/// device paired here, an unpair, a restart; a rollback to 1.5.5 whose own roster code takes in listings, pairs and unpairs; the
/// update back; and the device book lost on either version. After each step on this version: no credential the user removed is
/// taken again, no bound credential takes anything but its key, and no paired device is locked out, but for two cases. After the
/// book is lost, the pairing reset is due and nothing is taken until it is done. The other case is the one 1.5.5 leaves no record
/// of: it forgets a removed device once its relay confirms the unpair, so a device it removed is known only by its absence from
/// the last roster it wrote. A device absent from that roster (not listed, no controller key) is taken as removed, so a paired device
/// its relay left out of that last listing is given up with it, and a device paired while rolled back that no roster 1.5.5 wrote
/// names is not known at all. The test gives exactly those up, from the roster 1.5.5 left, before checking the rest.
#[test]
fn no_sequence_of_listings_rollbacks_and_losses_trusts_a_removed_device_or_unbinds_or_locks_out_a_paired_one() {
    on_lane(|lane| {
        for seed in 1..=300u64 {
            let mut draw = Draw(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path();
            let mut world = World::default();
            let initial: BTreeSet<String> = (0..3).map(|_| world.fresh_id()).collect();
            old_list(lane, dir, &initial.iter().cloned().collect::<Vec<_>>());
            world.relay = initial.clone();
            world.paired = initial;
            let mut roster = Some(keyed(lane, dir).unwrap());
            let mut rolled_back = false;
            let mut steps = Vec::new();
            for step in 0..14 {
                if let Some(current) = roster.as_mut() {
                    let choice = draw.next(7);
                    steps.push(["listing", "bind", "pair here", "unpair here", "restart", "rollback", "book lost"][choice]);
                    match choice {
                        0 => {
                            let listing = draw.some(&world.relay);
                            current.remember(lane, &rows(&listing)).unwrap();
                        }
                        1 => {
                            let unbound = draw.pick(&world.paired).filter(|id| current.device_check(id) == DeviceCheck::Unbound);
                            if let Some(id) = unbound {
                                let key = key();
                                current.bind_device(lane, &id, &key, step).unwrap();
                                world.bound.insert(id, key);
                            }
                        }
                        2 => {
                            let (key, id) = device_key();
                            current.approved(lane, &id, &crate::e2ee::approval_secret().1, step).unwrap();
                            current.bind_device(lane, &id, &key, step).unwrap();
                            world.relay.insert(id.clone());
                            world.paired.insert(id.clone());
                            world.bound.insert(id, key);
                        }
                        3 => {
                            if let Some(id) = draw.pick(&world.paired) {
                                current.queue_revoke(lane, &id).unwrap();
                                let revocation = current.revocation(&id).unwrap();
                                current.applied(lane, &id, revocation).unwrap();
                                world.remove(&id);
                            }
                        }
                        4 => roster = Some(keyed(lane, dir).unwrap()),
                        5 => {
                            roster = None;
                            rolled_back = true;
                            world.paired_back.clear();
                        }
                        _ => {
                            std::fs::remove_file(dir.join("devices.json")).unwrap();
                            roster = None;
                            rolled_back = false;
                        }
                    }
                } else if rolled_back {
                    let choice = draw.next(5);
                    steps.push(["1.5.5 listing", "1.5.5 pair", "1.5.5 unpair", "update", "book lost while rolled back"][choice]);
                    match choice {
                        4 => {
                            std::fs::remove_file(dir.join("devices.json")).unwrap();
                            rolled_back = false;
                        }
                        0 => old_list(lane, dir, &draw.some(&world.relay)),
                        1 => {
                            let id = world.fresh_id();
                            world.relay.insert(id.clone());
                            world.paired.insert(id.clone());
                            world.paired_back.insert(id);
                            old_list(lane, dir, &draw.some(&world.relay));
                        }
                        2 => {
                            if let Some(id) = draw.pick(&world.paired) {
                                old_list(lane, dir, &world.relay.iter().cloned().collect::<Vec<_>>());
                                old_unpair(lane, dir, &id);
                                world.remove(&id);
                            }
                        }
                        _ => {
                            // The update back. What 1.5.5 left: the devices its last roster holds as paired.
                            let file: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("clients.json")).unwrap()).unwrap();
                            let rewritten = file.get("deviceBook").is_none();
                            let pending: BTreeSet<String> =
                                file["pendingRevokes"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect();
                            let kept: BTreeSet<String> = file["clients"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|row| row["id"].as_str().unwrap().to_owned())
                                .chain(file["controllerKeys"].as_object().unwrap().keys().cloned())
                                .filter(|id| !pending.contains(id))
                                .collect();
                            let given_up: Vec<String> =
                                world.paired.iter().filter(|id| !kept.contains(*id) && (rewritten || world.paired_back.contains(*id))).cloned().collect();
                            for id in given_up {
                                world.give_up(&id);
                            }
                            rolled_back = false;
                            roster = Some(keyed(lane, dir).unwrap());
                        }
                    }
                } else {
                    // The device book was lost: the next start asks for the pairing reset and takes no device until it is done.
                    let at = format!("seed {seed} step {step}: {steps:?}");
                    let lost = keyed(lane, dir).unwrap();
                    assert!(lost.repair_required(), "{at}: a lost book asks for the reset");
                    for id in world.paired.iter().chain(&world.removed).chain(world.bound.keys()) {
                        assert!(!trusted(&lost.device_check(id)), "{at}: {id} is taken after the book was lost");
                    }
                    break;
                }
                if let Some(current) = roster.as_ref() {
                    let at = format!("seed {seed} step {step}: {steps:?}");
                    world.check(current, &at);
                    world.check(&keyed(lane, dir).unwrap(), &format!("{at}, loaded again"));
                }
            }
        }
    });
}

/// What a dev build with device keys on left in `dir`: a device book that unpairs `unpaired`, the mark that one was made, and the
/// roster's `deviceBook` member.
fn dev_build_leftovers(dir: &Path, unpaired: &str) {
    let book = serde_json::json!({
        "unbound": [], "committed": {}, "keys": {}, "unpaired": [unpaired], "refused": {}, "listed": true, "rosters": [], "repairRequired": false,
    });
    std::fs::write(dir.join("devices.json"), book.to_string()).unwrap();
    std::fs::write(dir.join("devices.made"), b"1").unwrap();
    let mut roster: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("clients.json")).unwrap()).unwrap();
    roster["deviceBook"] = serde_json::json!(true);
    std::fs::write(dir.join("clients.json"), roster.to_string()).unwrap();
}

/// The roster with device keys off and 1.5.5's own, each on its copy of the same files, read and written alike.
fn same_as_1_5_5(new: &Roster, new_dir: &Path, was: &v1_5_5::Roster, was_dir: &Path, ids: &[&String], at: &str) {
    let value = |value: serde_json::Result<serde_json::Value>| value.unwrap();
    assert_eq!(std::fs::read(new_dir.join("clients.json")).unwrap(), std::fs::read(was_dir.join("clients.json")).unwrap(), "{at}: the roster file");
    assert_eq!(value(serde_json::to_value(new.list())), value(serde_json::to_value(was.list())), "{at}: the device list");
    assert_eq!(value(serde_json::to_value(new.controller_keys())), value(serde_json::to_value(was.controller_keys())), "{at}: controller keys");
    assert_eq!(value(serde_json::to_value(new.owed_access())), value(serde_json::to_value(was.owed_access())), "{at}: owed access");
    assert_eq!((new.pending(), new.repair_required()), (was.pending(), was.repair_required()), "{at}: queued unpairs, reset");
    assert!(new.security().is_empty(), "{at}: no device key is shown");
    for id in ids {
        assert_eq!(new.revocation(id), was.revocation(id), "{at}: {id}'s revocation");
        let refused = was.pending().contains(id);
        assert_eq!(new.device_check(id), if refused { DeviceCheck::Unpaired } else { DeviceCheck::Unbound }, "{at}: {id} taken as 1.5.5 takes it");
    }
}

/// With device keys off every call is 1.5.5's on the same files. Beside 1.5.5's own roster code on a copy of them, each operation
/// leaves the roster file byte for byte as that version leaves it, and reads back as it reads it (a phone is refused only while its
/// unpair is queued), over what a dev build with device keys on left: the device book unpairing a listed device, its mark and the
/// roster's `deviceBook` member are never read (the device connects), the first two never touched, the member dropped by the first
/// write as 1.5.5 drops it. A damaged roster is set aside and answered as 1.5.5 answers it.
#[test]
fn with_device_keys_off_every_write_and_read_is_1_5_5s() {
    on_lane(|lane| {
        let (new_dir, was_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (new_dir, was_dir) = (new_dir.path().to_owned(), was_dir.path().to_owned());
        let (x, y, z) = (id(1), id(2), id(3));
        let ids = [&x, &y, &z];
        for dir in [&new_dir, &was_dir] {
            old_list(lane, dir, &[x.clone(), y.clone()]);
            dev_build_leftovers(dir, &x);
        }
        let (book, made) = (std::fs::read(new_dir.join("devices.json")).unwrap(), std::fs::read(new_dir.join("devices.made")).unwrap());
        let mut new = Roster::load_with(lane, &new_dir, false).unwrap();
        let mut was = v1_5_5::Roster::load(lane, &was_dir).unwrap();
        same_as_1_5_5(&new, &new_dir, &was, &was_dir, &ids, "loaded");

        let (first_key, second_key, owed_key) = (key(), key(), key());
        let steps: Vec<(&str, Box<dyn Fn(&mut Roster, &mut v1_5_5::Roster)>)> = vec![
            (
                "listed",
                Box::new(|new, was| {
                    new.remember(lane, &rows(&[x.clone(), y.clone(), z.clone()])).unwrap();
                    was.remember(lane, &old_rows(&[x.clone(), y.clone(), z.clone()])).unwrap();
                }),
            ),
            (
                "a controller key",
                Box::new(|new, was| {
                    new.set_controller_key(lane, &y, &first_key).unwrap();
                    was.set_controller_key(lane, &y, &first_key).unwrap();
                }),
            ),
            (
                "a controller key replaced",
                Box::new(|new, was| {
                    new.set_controller_key(lane, &y, &second_key).unwrap();
                    was.set_controller_key(lane, &y, &second_key).unwrap();
                }),
            ),
            (
                "an unpair the relay confirms",
                Box::new(|new, was| {
                    new.queue_revoke(lane, &y).unwrap();
                    was.queue_revoke(lane, &y).unwrap();
                    let (mine, its) = (new.revocation(&y).unwrap(), was.revocation(&y).unwrap());
                    new.applied(lane, &y, mine).unwrap();
                    was.applied(lane, &y, its).unwrap();
                }),
            ),
            (
                "an unpair left queued",
                Box::new(|new, was| {
                    new.queue_revoke(lane, &z).unwrap();
                    was.queue_revoke(lane, &z).unwrap();
                }),
            ),
            (
                "approved again",
                Box::new(|new, was| {
                    new.repaired(lane, &z).unwrap();
                    was.repaired(lane, &z).unwrap();
                }),
            ),
            (
                "an unpair of the device the dev build's book unpaired",
                Box::new(|new, was| {
                    new.queue_revoke(lane, &x).unwrap();
                    was.queue_revoke(lane, &x).unwrap();
                }),
            ),
            (
                "owed access taken over",
                Box::new(|new, was| {
                    new.owe_access(lane, std::slice::from_ref(&owed_key), true).unwrap();
                    was.owe_access(lane, std::slice::from_ref(&owed_key), true).unwrap();
                }),
            ),
            (
                "owed access settled",
                Box::new(|new, was| {
                    let owed = new.owed_access();
                    new.settle_owed_access(lane, &owed.keys, owed.unknown).unwrap();
                    was.settle_owed_access(lane, &owed.keys, owed.unknown).unwrap();
                }),
            ),
            (
                "cleared",
                Box::new(|new, was| {
                    new.clear(lane).unwrap();
                    was.clear(lane).unwrap();
                }),
            ),
        ];
        for (at, step) in &steps {
            step(&mut new, &mut was);
            same_as_1_5_5(&new, &new_dir, &was, &was_dir, &ids, at);
        }
        let new = Roster::load_with(lane, &new_dir, false).unwrap();
        let was = v1_5_5::Roster::load(lane, &was_dir).unwrap();
        same_as_1_5_5(&new, &new_dir, &was, &was_dir, &ids, "loaded again");

        for dir in [&new_dir, &was_dir] {
            std::fs::write(dir.join("clients.json"), b"{ damaged").unwrap();
        }
        let new = Roster::load_with(lane, &new_dir, false).unwrap();
        let was = v1_5_5::Roster::load(lane, &was_dir).unwrap();
        same_as_1_5_5(&new, &new_dir, &was, &was_dir, &ids, "damaged");
        assert_eq!(std::fs::read(new_dir.join("clients.json.corrupt")).unwrap(), b"{ damaged", "set aside");

        assert_eq!(std::fs::read(new_dir.join("devices.json")).unwrap(), book, "the dev build's book is never touched");
        assert_eq!(std::fs::read(new_dir.join("devices.made")).unwrap(), made, "nor its mark");
        assert!(!new_dir.join("devices.json.corrupt").exists(), "nor read");
    });
}
