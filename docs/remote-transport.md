# Direct transport (phone ↔ PC over WebRTC)

All live phone↔PC traffic travels over an always-on WebRTC data channel when
one works. That covers RPCs, state sync, file transfer and media, and the JPEG
view.

The relay (`apps/relay`) keeps these jobs:

- pairing;
- signaling;
- presence and heartbeat;
- TURN credentials;
- push;
- the role of fallback carrier.

Code contract: `apps/desktop/src/shared/remote-transport.ts`. Handshake and
E2EE domains: `apps/desktop/src/shared/remote-e2ee.ts`.

## 1. Negotiation and handshake binding

### Capability

- The capability is `transportWebrtc: 1`, offered on the E2EE challenge and
  selected on the hello. It is independent of `browserWebrtc`.
- Selecting it requires the offer **and** `binaryFrames` on both sides
  (`relayE2EETransportNegotiated`).
- A transport session is one E2EE session: one challenge and one
  `RelayE2EEChannel`.
  - Its `sessionId` is the challenge, which is also the media lane's `sid`.
  - A new handshake is a new session and resets the stream. A carrier failure does not.
- **Binary records** (`binaryRecords: 1`) ride on the transport: the PC offers
  them on the challenge beside `transportWebrtc`, and a phone that selects the
  transport declares them on its hello. Both members are in the transcript, so
  a relay that strips or adds either fails the handshake like any other
  member. The server refuses a hello that declares them without the offer or
  without selecting the transport. Both channels keep the result
  (`Channel::binary_records`, `RelayE2EEChannel.binaryRecords`); the session's
  record format follows it (§3, "Application messages above the record
  layer"), attached messages for file bytes included.
  - **New PC, old phone:** the old phone declares nothing; every record is the
    one of today (JSON, `transport-fragment`, base64 media `chunk`, base64
    file bytes).
  - **Old PC, new phone:** the old PC offers nothing; the new phone's hello is
    the one an old phone sends, and every record is the one of today.

### Transcript

The transcript is SHA-256 over two parts, both as canonical JSON:

- the challenge **exactly as offered**;
- the hello **exactly as sent**, without its proof.

It therefore covers every offered and selected capability, binary framing
included. The client adds its extra hello members through
`createRelayE2EEClientHandshake(…, { transportWebrtc, helloFields })`, so the
transcript covers what is actually sent. Today the shim instead spreads them
over the finished hello.

### Selection is proven

A hello that selects transport carries the **transport proof**:

- `HMAC(pairingSecret, legacyProofPayload ‖ "\0transport\0" ‖ transcript)`.
- The server rejects the hello if:
  - it selects transport without an offer;
  - it selects transport without binary frames on both sides;
  - its transcript does not match.
- So stripping, adding or altering the selection, or any hello member, fails
  the handshake.

### The offer is confirmed

A server that **offered** puts `transcript` into its `e2ee-ready`. That message
is the first application message, authenticated by the channel.

A client that opted in (`transportWebrtc: true`) cannot seal anything until
`channel.confirmHandshake(ready)` has accepted it:

- If `ready` has a transcript, it must equal the client's own transcript.
- If `ready` has none, that is the authenticated word of a host that offered
  nothing. It is accepted only if this client saw no offer either.

A relay that strips the offer, or `binaryFrames`, from the challenge therefore
gets a refused session, never a silent legacy one. The phone opts in only when
the challenge **it saw** offered the transport (§6), so after a strip it has not
opted in. The transcript gives the strip away instead: only an offering host
adds one, so a phone that saw no offer and receives a `transcript` in
`e2ee-ready` refuses the session.

**How `e2ee-ready` travels — exactly one way per session.** Both ends know,
from the challenge and the hello, whether the session is a transport session
(the server offered `transportWebrtc` with `binaryFrames`, and the hello
selected it):

- **Transport session:** `e2ee-ready` is the app stream's record **1** — the
  first box the server seals with `encryptBinary` (app domain, sequence 1) —
  pushed through the stream core like any record (retained until acked) and
  sent on the relay as an `MXT` kind-1 transport record. Nothing is sealed in
  the app domain before it. The client takes it from the receiver
  (`next()` → open → `confirmHandshake` → `commit`) and must not accept a
  bare E2EE box (or any other framing) as `e2ee-ready` in such a session.
- **Every other session:** the legacy `e2ee-ready`, exactly as today (a host
  that offered still adds `transcript`; an older browser ignores it).

### Explicit compatibility paths

- **Older browser** (no opt-in): it sends a legacy hello with the legacy proof.
  An offering host serves it a legacy session. Nothing is downgraded, because
  that browser could never select transport.
- **Older or gated host** (no offer): its `e2ee-ready` carries no transcript.
  The browser saw no offer, so it does not opt in and uses a legacy session
  (a `transcript` in that `e2ee-ready` would be refused, above).

### Legacy, byte for byte

When neither side offers, nothing on the wire changes:

- the hello members and their order;
- the proof (`HMAC` over the legacy payload);
- `e2ee-ready` (`handshakeConfirmation()` returns `{}`);
- the channel key;
- the AAD and boxes.

`shared/remote-e2ee-transport.test.mjs` checks this against an independently
derived legacy key.

### Device identity (device keys)

**Present, off in 1.5.6.** Everything in this section is in the code and its
tests, behind one switch per side, both off: `DEVICE_KEYS`
(`native/core/crates/mixdog-remote/src/lib.rs`) on the PC and
`RELAY_DEVICE_KEYS` (`apps/desktop/src/shared/remote-device-keys.ts`) on the
phone page. Neither is a setting; only the tests of this code turn them on
(`RemoteRuntime::with_device_keys`, `Roster::load_with`, a page context's
`deviceKeys`). Off, a 1.5.6 PC and page pair, approve, say hello, list,
unpair and keep their files exactly as 1.5.5:

- The challenge offers no `deviceKey`; an approval seals the pairing material
  alone (no credential id, no approval secret); a claim is asked about whatever
  id it names, and approving a device again withdraws its queued unpair.
- A phone is refused at the open only for naming no credential or one whose
  unpair is queued; it is never held for a listing.
- The roster is 1.5.5's own code (`identity/roster_1_5_5.rs`, unchanged from
  the v1.5.5 tag): `clients.json` is written byte for byte as 1.5.5 writes it.
  `devices.json`, `devices.made` and a `deviceBook` member a dev build left are
  never read or written (1.5.5 drops the member with its next write, and so
  does 1.5.6).
- The device list is the relay's listing, with no `deviceKey` state.
- The page claims under its own container id, makes no device key, writes no
  key mark, presents no key and refuses no challenge for want of the offer;
  a key, offer mark or key mark a dev build left is not read.

Why it is off: with the book deciding which credentials are paired, cases an
ordinary user reaches without any hostile relay end in a lock-out that only a
re-pair undoes, and they cannot all be closed because 1.5.5 records nothing
of what it unpaired:

- Taking in a rollback's roster (`write_taken_in` writes the roster before
  the book): with a device removed while rolled back (`roster_tests.rs`, the
  omitted-device fixture) the rewritten roster is byte for byte the earlier
  1.5.6 one, so a process that dies between the two writes leaves the old
  book recognising its digest and trusting the removed device.
- Losing both `devices.json` and `devices.made` beside a roster 1.5.6 marked:
  the start is taken for an upgrade's first one, and migration trust opens
  again.
- A lost or damaged book, by design, pairs nothing until the pairing reset:
  every phone has to be paired again.

The rest of this section describes the code as it runs with the switches on,
for the version that ships it.

Every paired phone holds the same pairing secret (sealed to it at approval),
and the relay names the phone's credential in `client-open`. So the pairing
secret proves only that a phone is paired; the credential, which owns its kept
session, leases and transfers, is the relay's word. A **device key** makes it
the phone's own proof.

- **Key.** Each pairing on the phone has an ECDSA P-256 key whose private
  half cannot be exported, made on first use (when a challenge offers it). It
  is kept as a CryptoKey in the pairing's own durable record (IndexedDB
  `mixdog-remote-pairing`, `deviceKey`), so the pairing and its key are kept
  or lost together; localStorage holds only its public half, after the id of
  the pairing it was made for (`mixdog.remote-device-key`: `<browserId>
  <publicKey>`), as a sign one was made for that pairing. A 1.5.5 page (served
  while the PC is rolled back) that pairs the container again writes a record
  without a key under a new id and leaves the sign as it was; the sign then
  names another pairing, so the update makes the new pairing a key of its own
  instead of dropping it as one whose key was lost.
  - localStorage trimmed: the pairing is restored from the record, key
    included.
  - Record lost, localStorage kept: once a key was made, the pairing is
    dropped and the phone asks to be paired again, never signing with another
    key. Before one was made, the record is written again.
  - A pairing only localStorage holds (approved before 1.5.0, which added the
    record): the first key is written with the pairing into a new record.
  - A record that cannot be written: no key is presented, and a credential
    paired before device keys stays unbound. A claim is not made at all: its
    key is written to the record first.
  - A claim writes its key into the record its approval will fill, and the
    approval keeps it, with the approval secret; an unpair or a refused
    pairing deletes the record, key and all.
  - A claim never writes over a record that holds a pairing this page did not
    drop (localStorage lost it, or the read at start failed): the pairing is
    restored from the record and the page reloads with it
    (`claimDurableDeviceKey`, `DurablePairingHeldError`). A browser tab, which
    runs as the app only with its direct-browser mark (`mixdog.directBrowser`,
    gone with the rest of localStorage), is marked again before that reload,
    so the next boot dials instead of asking to pair again.
  - A record that cannot be read or written when the PC takes the pairing
    only with its key: the hello goes without the key, and the PC's `this
    device answers with its device key` (or a record that cannot say whether
    the offer was seen) ends the attempt as `device key unavailable`; the
    phone stops redialing and shows *Could not verify the connection. Try
    again.* with a reload, its pairing kept (`relay-session.ts`,
    `phone-client.ts`, `remote-shim-boot.ts`).
- **Offer and hello.** The core offers `deviceKey: 1` on every challenge. A
  phone that holds a key adds `devicePublicKey` (raw point, base64url) to its
  hello and `deviceSignature` (P1363 `r‖s`) over
  `context\0device\0challenge\0serverPublicKey\0clientPublicKey\0transcript`.
  The transcript (above) leaves out `proof` and `deviceSignature` and covers
  everything else, the key and the offer included. A hello that presents a
  key, plain or transport, carries the transcript-covering `proof`
  (`e2ee/handshake.rs` `accept_client_hello`, `create_client_handshake`;
  `shared/remote-e2ee.ts` mirrors), so a relay that strips both device members
  breaks the proof: the hello is closed with `relay encryption authentication
  failed` and nothing is bound or refused on it. A hello without a key is,
  byte for byte, what the 1.5.5 page sends for the same challenge
  (`remote-e2ee-device-key.test.mjs`, a vector made with that page's code).
- **Approval is confirmed by the device.** A phone claims its pairing under
  the id of its device key: `device_key_id`, SHA-256 of the raw point in
  lowercase hex (`e2ee/mod.rs`; `relayDeviceKeyId` on the page). That id is
  the credential the relay routes by (64 hex characters, a routing id the
  relays already take), so the relays and the claim frames are unchanged. The
  PC asks the user only about a claim whose `clientId` is a device key id; any
  other is denied unasked and logged (`clients/claims.rs`
  `ClaimStep::Refused`). The id is still the relay's word: a relay could put
  another device's id (one unpaired here that kept the pairing secret, say)
  into a phone's claim. So the approval pairs nothing by itself. It makes a
  random approval secret (`approval_secret`), writes the SHA-256 of it to the
  book as an approval of that id (`approved`; the credential is *approved*),
  and only then seals the pairing material, the id and the secret to the
  claim's key (`seal_pairing_for`, `ClaimBindings::approve`); an approval that
  cannot be written is not sent, the claim is denied and the window told
  (`resolve_claim`). The page refuses a sealed approval that names another id,
  and keeps the secret with its device key in the pairing's durable record.
  The credential becomes a paired device only when a hello signed with the key
  whose id it is presents that secret (`deviceApproval`, covered by the
  transcript the key signs; `clients/table.rs` `handshake`); that hello binds
  the key (`bound`) and takes the credential back from an unpair of it, which
  stays queued until then (`bind_device`). A hello signed with that key
  without the secret, or with another, is closed (`relay encryption
  authentication failed`) and changes nothing. Until confirmed, an approval
  outranks an unpair in the check of a phone, but only its secret's holder
  gets through. The secret is sealed to the claimant alone, so a relay that
  changed the id gets nothing for that id, and the real phone never confirms
  an approval naming an id it did not claim. Approving a device that is paired
  already leaves it as it is. A credential an earlier version approved under a
  device key id (a 1.5.6 page paired with 1.5.5) is committed without a
  secret: its key alone binds it.
- **Binding.** The PC's device book (`devices.json`, beside `clients.json`)
  holds, per paired credential, one of: unbound (paired before device keys),
  committed (approved here, its key's id), or the bound key. The first hello
  of an unbound credential that is signed with a key binds that key, written
  before `e2ee-ready` is sent; the credential's sessions opened on the pairing
  secret alone are then closed (`device key bound`). From then on, and for a
  committed credential from its approval, a hello without a key is closed with
  `this device answers with its device key` (the phone redials, its pairing
  kept), and one signed with another key is refused with `another device took
  this device's place`. Both are recorded as a refused hello, logged and shown
  beside the device (`clients/table.rs` `handshake`, `access/runtime.rs`
  `refused_device`, `identity/roster.rs` `bind_device`, `refuse_device`).
- **Who is paired.** The book is this PC's own source of truth: a credential
  it holds as unbound, committed or bound is a paired device; anything else is
  refused at the open (`client-open`), whatever the relay says. It keeps the
  credentials it unpaired, too, and only a confirmed approval here takes one
  back. An unpair moves a credential to unpaired at once, in the write that
  queues the revocation, so neither its key nor the pairing secret opens it
  again, before or after the relay confirms; other devices are untouched. A
  rotation leaves nothing paired. A relay listing gives the devices their
  names and never adds to the book, with the one exception below. Only a
  credential an unpair can name (`is_credential_id`, what `revoke-client`
  takes) is ever taken in, from a listing or an earlier version's roster.
- **The device list is the book's.** The PC's paired-device list (the state
  section, the descriptor, `list_clients`) shows every credential a hello can
  be taken for, and every one whose unpair is queued (`Removing…`), named as
  the relay last listed it and with no name when the relay leaves it out; a
  credential the relay lists that is not paired here is not shown
  (`Roster::list`). A relay cannot hide a device that has access.
- **Upgrade (devices paired before 1.5.6).** The first run makes the book from
  the roster 1.5.5 left (its devices and controller-key holders, not those
  whose unpair is queued), all unbound, so they connect on their first attempt.
  A 1.5.5 install that never wrote a roster (its relay never answered a
  listing) has its E2EE identity, which says phones may be paired: its book
  starts empty and waits for the first listing like any other upgrade. Only a
  new install (neither file) starts with a book that takes nothing from a
  listing, written at once, before its identity exists.
  That roster is the relay's last listing, so a phone approved while that
  listing failed can be missing. The relays list only when asked
  (`list-clients`) and re-announce the phones already on them (`client-open`)
  as the PC's leg opens, before any answer. So an open of a credential the book
  lacks, before the relay's first listing is in, asks for a listing itself and
  waits for it (at most one control timeout, 5 s). That first listing is taken
  in, once: every credential it names that the book neither holds nor unpaired
  is added as unbound, and each is written to `daemon.log`
  (`remote device identity: device … taken in from the relay's first listing
  after the upgrade`). This
  is the one time the PC takes the relay's word that a credential is paired. If
  the relay answers no listing the phone is closed with `paired devices are
  being listed`, a close it redials on with its pairing kept, and its next
  open asks again.
- **Old phone page, new PC.** It never presents a key; its credential stays
  unbound and connects on the pairing secret as before. A new pairing from it
  is denied (its claim names no device key id); such a page also fails the
  PC's exact-version `initialize` gate, so it could not be used anyway.
- **New phone page, old PC.** The old PC offers no `deviceKey`, so the phone
  presents none: the legacy and transport hellos are as before, for a pairing
  that has not seen its PC offer device keys (one that has answers no
  challenge without the offer: Downgrade, below). It claims under its device
  key's id, which an old PC approves as any other id.
- **Downgrade.** Binding is the PC's record, not a hello member: stripping the
  key from a hello breaks the proof, and a bound or committed credential
  refuses (and records) a hello without a key. On the phone, the first
  challenge that offers device keys marks the pairing's durable record
  (`deviceKeysOffered`, written with the key; `remote-pairing-durable.ts`
  `ensureDurableDeviceKey`). After that, a challenge without the offer is
  answered with no hello at all: the attempt ends `device key withheld`, the
  phone stops redialing and shows *The connection to your PC came without its
  request for this device's key, so this device did not connect. Reload this
  page. If it keeps happening, the connection may be tampered with: on your
  PC, remove this device, then pair it again.* (`relay-session.ts`
  `answerChallenge`, `phone-client.ts`, `remote-shim-boot.ts`). A page that
  never saw the offer, answered a challenge without it and is refused with
  `this device answers with its device key` shows the same: the PC offers on
  every challenge, so the offer was removed on the way. Its transport hello
  proves the challenge as the page saw it, so the PC's check against the
  challenge it sent fails; the PC tells that from a wrong pairing secret (the
  hello verifies against its challenge without the offer: `offer_withheld`) and
  closes it with that same reason, not `relay encryption authentication
  failed`, so the page says the offer was withheld and keeps its pairing
  instead of dropping it (`clients/table.rs` `handshake`). A new approval
  writes a new record without the mark.
- **A book that cannot be read, or is lost.** It is never made again from
  `clients.json`, which is the relay's listing: that would open bound devices
  to the pairing secret and pair unpaired ones again. A book that cannot be
  read fails the roster's load, which the next start or operation tries again
  (the leg does not come up meanwhile, and nothing is written over the file).
  One that is damaged (kept aside as `devices.json.corrupt`; a file missing
  any member this version always writes, `{}` included, is damaged), or
  missing once a book was made, is replaced by a book that pairs nothing,
  keeps every credential `clients.json` names unpaired and holds the pairing
  reset as due (`repairRequired`, in the book itself): the reset that a
  damaged roster already asks for follows, and every phone pairs again
  (`Roster::load`). That a book was made is kept in `devices.made`, written
  once the first book is on disk and never removed: a rollback drops the
  roster's `deviceBook` mark but leaves that file, so a book lost after a
  rollback is a lost book, not an upgrade's first start.
- **The book alone decides; writes.** Which credentials are paired, with which
  key, which are unpaired, and whether the reset is due are the book's; the
  roster gives names, queued revocations and controller keys. Every change
  that writes `clients.json` writes the book first, and that book names the
  SHA-256 of the roster on disk and of the one about to be written
  (`rosters`). So wherever the process ends or a write fails, the roster on
  disk is one the book has taken account of, and the next start trusts what
  the book says; a roster with neither digest was written by 1.5.5 since (its
  bytes never match: it drops the `deviceBook` member this version writes),
  and is taken in once (Rollback, below), the book written with it before
  anything else. A change of the book alone (a key bound, a refusal, an
  approval) writes only the book. A confirmation that withdraws a queued
  unpair writes that withdrawal first and the binding after, so a failed write
  leaves the device approved, never bound with its revocation still due. A
  failed write leaves in memory what the files say: nothing of the change when
  the book was not written, the book's part when `clients.json` was not
  (`identity/roster.rs` `persist`, `write`). That each write of each operation
  can be cut short, by a failed write or the process ending, and the next load
  finds the operation done or not done, is tested write by write
  (`identity/roster_tests.rs`). An unpair is in
  force once the book holds it: one whose book cannot be written is reported as
  failed before the relay is asked, and the device stays paired; one whose
  `clients.json` cannot be written after the book is done: the connection is
  closed, the relay asked, and the revocation and the owed controller key stay
  queued in memory; a start, finding the book's unpaired credential still
  listed or holding a controller key in `clients.json` with no revocation
  queued, queues both again (`queue_revoke`, `owed_revocations`,
  `revoke_client`). A relay confirmation that cannot be written leaves the
  revocation queued for the next leg, and the unpair stands. A key that cannot be
  written closes the open with `device key not recorded` and is logged; a
  refusal that cannot be written is still refused and logged as not recorded;
  the devices the upgrade's first listing took in are logged even when the
  write after the book fails.
- **Rollback to 1.5.5.** 1.5.5 neither reads nor writes `devices.json`, and
  drops the `deviceBook` mark from `clients.json` on its next roster write.
  While rolled back, the PC takes every paired phone on the pairing secret
  alone, as 1.5.5 always did, and a device it pairs gets no device-key
  binding. A phone page still open from 1.5.6 meets challenges without the
  offer and asks for a reload (above); the reloaded page is the PC's version
  and connects. Back on this version, a roster 1.5.5 wrote is taken in once
  (`Roster::load`, `reconciled`). 1.5.5 records nothing of an unpair once its
  relay confirms it: the device is simply gone from its roster. So a
  credential the book holds as paired that this roster no longer holds as
  paired (not listed, no controller key, or its unpair queued) is unpaired,
  whatever this version listed before; one the book holds that it does hold
  keeps its key, or stays committed or unbound; one it holds that the book
  neither holds nor unpaired is taken in as unbound (one whose id is a device
  key id as committed), unless the pairing reset is due. A credential unpaired
  on this version never comes back: the book keeps it unpaired. Two cases
  follow from 1.5.5 recording nothing, and no file can settle them: a paired
  device that 1.5.5's relay left out of the last listing 1.5.5 wrote (and that
  holds no controller key) is taken as removed and must be paired again; and
  a device removed while rolled back that the relay listed again before
  1.5.5's last write is taken as still paired (as it was: bound to its old
  key, or unbound) until it is removed again. A device paired while rolled
  back that no roster 1.5.5 wrote names is not known here. These are tested
  over generated sequences of listings, rollbacks run by 1.5.5's own roster
  code, updates and book loss (`identity/roster_tests.rs`). A phone paired again from the 1.5.5
  page while rolled back has a new credential, taken in as above, and keeps
  that pairing on the update (Key, above). For release notes: *rolling
  back to 1.5.5 keeps all pairings working (a phone page left open asks for a
  reload); devices secured on 1.5.6 stay secured when you update again;
  devices paired while on 1.5.5 are secured at their next connection after you
  update again; a device you removed while on 1.5.5 that still shows in the
  device list after you update must be removed again, and a device missing
  from 1.5.5's device list when you update must be paired again.*
- **Seen by the user.** Each paired device in the PC's device list shows
  `Secured {when}` (bound or committed), or `Not secured yet: secured when it
  next connects` (unbound), and `Another device was refused as this one
  {when}` after a refused hello, with another key or without one
  (`settings/connection-panel.tsx` `deviceKeyText`, from `deviceKey` in the
  client list). `daemon.log` gets a `remote device identity:` line for the
  first key bound to a device paired before device keys, for each refused
  hello (credential and the refused key's id, shortened, or `without a device
  key`; `not recorded` when its write failed), for a key that could not be
  written, for each claim denied unasked and for each device taken in from a
  listing. A phone refused because its credential takes another key says:
  _Another device has taken over this device on your PC. On your PC, remove
  this device, then pair it again._ (`isDeviceTakenClose`,
  `deviceTakenMessage`), not the generic pairing-lost text; one whose offer
  was withheld says so (Downgrade, above).
- **Pairing secret not rotated.** An unpair does not rotate the pairing secret
  every paired phone shares. It would not close anything binding leaves open:
  bound and committed credentials ignore the secret without their key, an
  unpaired credential is refused whatever it presents, and a remaining unbound
  device could only receive a new secret inside its next session, which is
  the moment its key binds and its window closes anyway. What rotation would
  add is a lock-out: an unbound device offline past the grace could no longer
  connect without pairing again, which the upgrade must not cause.
- **Remaining window.** Devices approved on 1.5.6 or later have none. For each
  device paired before 1.5.6 (or while rolled back), from the upgrade until its
  own first signed hello: a phone that holds the pairing secret (another
  paired phone, or a former phone that kept it after its unpair) **and** a
  relay that names it as that credential in `client-open` can open the
  device's credential, take its kept session, leases and transfers, and bind
  its own key first. The PC cannot tell that phone from the device; it logs
  the binding as the device being secured. The real device's next connection
  is then refused (with another key: the taken message above; without one,
  because the relay removed the offer from its challenges: the withheld
  message), the refusal is logged and shown beside the device, and removing
  that device on the PC ends the impostor's access at once. The window closes
  for a device at its first signed hello, in practice its first connection
  after the upgrade (the PC's `initialize` gate takes only a page of its own
  version). It stays open for a device that never connects again (shown as not
  secured until it is unpaired), for a page whose durable record cannot be
  written (it presents no key), and for as long as the relay removes the offer
  from the challenges of a device that has never seen it and answers with a
  plain hello (the PC takes that as before, until another phone binds first; a
  transport hello is refused as the offer withheld, Downgrade above). Two entries take the relay's word, once each: the upgrade's first
  listing and, after a rollback, the roster 1.5.5 wrote from its listings. A
  credential either names that the book neither holds nor unpaired is taken in
  as unbound, so it is in the window above; one unpaired on this version never
  is. One unpaired while rolled back stays paired as it was if the relay
  listed it again before 1.5.5's last roster write (Rollback, above). A relay
  that serves the
  phone page can also run its own code there; a device key it cannot export
  limits that to the time the page is open.

## 2. Cryptographic domains

The keys come from the same ECDH secret, with the pairing secret as HKDF salt.
They are separated by HKDF info:
`mixdog-relay-e2ee-v1\0transport\0<domain>\0<direction>\0<challenge>\0<serverPublicKey>\0<clientPublicKey>`.
Each key is per direction, and the AAD names the domain, the direction and the
sequence.

| Domain    | Use                                                                                                   | Replay rule                                                                                                                                                                                                                                                           |
| --------- | ----------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `app`     | The sequenced application stream (E2EE binary box `MXE\x01`).                                         | The stream core releases boxes strictly in order, so the existing high-water check holds.                                                                                                                                                                             |
| `control` | Signaling, acks, repairs, ping/pong (`MXC\x01`, `sealControl(value, lane)`/`openControl(raw, lane)`). | One sequence space, the lane bound into the AAD and checked **per authorized lane** (each carrier is a FIFO lane): a box at or below its lane's high-water mark, or on a retired lane, is `stale`. A box for another lane, or unauthentic, throws. Derivation in §10. |

A session both ends declared `resume` on (§5 "Resume") also derives a resume
key (HKDF purpose `resume`). It is an HMAC key that only proves the session on
a new relay leg and never seals a record.

A transport app record carries at most 1 MiB of plaintext, both before deflate
and after inflate (`RELAY_E2EE_TRANSPORT_MAX_PLAINTEXT_BYTES`). Every check
that can refuse runs **before** the sequence is assigned, so a refusal never
leaves a hole. A sealing failure after assignment marks the stream broken, and
the session ends.

## 3. Wire format (same bytes on both carriers)

Every carrier message is `MXT\x01 | kind | body`. It is one data-channel
message, or the data of one binary relay frame (never marked `droppable`).

| Kind        | Body                                                                                                  |
| ----------- | ----------------------------------------------------------------------------------------------------- |
| 1 `app`     | One whole E2EE box (≤ `MAX_MESSAGE_BYTES` − 5). Its sequence is its own header's.                     |
| 2 `chunk`   | `u64 sequence, u32 index, u32 count, u32 total`, then bytes `[index·CHUNK_BYTES, …)` of a larger box. |
| 3 `control` | One control box (≤ `REMOTE_TRANSPORT_MAX_CONTROL_BOX_BYTES`).                                         |

### Channels on the direct carrier

- **`mixdog-transport`** (reliable, ordered) carries kinds 1 and 2 only.
- **`mixdog-transport-control`** carries kind 3 only: acks, repair, ping and
  pong.
  - It is reliable and **ordered**, and sits on the same peer connection; its
    own order makes it a FIFO control lane.
  - **What the separate stream guarantees, and what it does not.** SCTP
    orders delivery per stream (RFC 9260 §6.6), so a control message is never
    held for in-order delivery behind a lost or late app message. It does
    **not** escape the shared path: every data channel of one peer connection
    rides one SCTP association over one DTLS/UDP flow (RFC 8831 §5), so control
    shares the congestion window and the association's send buffer with bulk.
    The desktop's association sends its streams by fair queueing over bytes,
    a whole message at a time (`native/core/vendor/rtc-sctp/MIXDOG.md`), so a
    control message waits for the app message already being transmitted
    (≤ `MAX_MESSAGE_BYTES`, 65 466 bytes; no I-DATA in browsers, RFC 8260),
    not for the app channel's whole queue. The browser's own stream scheduler
    decides the same for the phone's direction.
  - **App records behind bulk.** Records are delivered in sequence order, so a
    small record (a streaming delta, a call, a cancel) sealed during a large
    reply or a media stream waits for the bulk sealed ahead of it. On a direct
    carrier bulk is admitted only while the app channel holds at most what the
    path holds 1.75 times over (`path::PathDrain`: the delivery rate the
    association measured times its shortest round trip,
    `native/core/vendor/rtc-sctp/MIXDOG.md`, at least 64 KiB; two round trips
    of what the phone acknowledged under upstream's congestion control, which
    measures no rate), which the carrier reads, reports as
    `Window` from its open on, and sets as the app channel's
    `bufferedAmountLowThreshold`; on the relay it is `BUFFER_LOW_BYTES`. What
    the app channel holds counts its `bufferedAmount` and what its writer still
    holds, and its low event follows that count
    (`native/core/vendor/rtc/MIXDOG.md`); the writer reports again when it
    empties. A part of a large message (`PART_BYTES`, fixed on the wire), or an
    attached reply of one record, is admitted whole, so the wait is at most that
    bound plus one record, and nothing is written while the two channels'
    `bufferedAmount` plus what their writers still hold exceed
    `BUFFER_HIGH_BYTES`. There is no fixed latency guarantee beyond that.
  - The phone keeps every message in its place (no overtaking, and no bulk
    admission of its own: it sends no media stream), so a message it sends
    waits for the messages it sent earlier by design.
- **Where the carrier runs.** The coordinator and the peer connections both
  run in the core daemon (`mixdog-remote`: `transport/session.rs` owns the
  coordinator, `webrtc/carrier.rs` one task per connection). A carrier message
  goes from the coordinator to the connection's channel writer in the same
  process; nothing crosses to the desktop app, and the direct carrier does not
  need the app running.
  - **Backpressure** for a connection is the bytes handed to its channel
    writers and not yet reported written, plus each channel's last reported
    `bufferedAmount` (`Peer::load`). App records stop `CONTROL_RESERVE_BYTES`
    short of `BUFFER_HIGH_BYTES`, so a control box always finds room.
  - A connection that fails (ICE, DTLS, a channel error) or stops making
    progress for `MAX_IDLE_TIMEOUT_MS` is closed and the session goes back to
    the relay.
- The receiver accepts kind 3 from the control channel and from the relay,
  and opens it with the lane it came on.
- **Control lanes** (`RelayE2EEControlLane`): `{kind:'relay'}`, or
  `{kind:'direct', epoch, connectionId}` for one peer connection. The
  `connectionId` is the one its offer minted; the **epoch** is the
  `generation` of the offer that first created that connection.
  - **An ICE restart keeps the lane.** It raises the generation on the same
    `connectionId`, but the SCTP association and its ordered control stream
    survive it, so it is the same FIFO lane: nothing is registered, activated
    or retired, and the epoch stays the creating offer's generation. Only a
    new `connectionId` is a new lane. This is what the epoch floor needs: a
    new connection's creating generation is above every earlier one
    (generations only rise), so it always registers, while no restart can
    ever re-register or bump a lane.
  - **Authenticated.** `sealControl(value, lane)` binds the lane (kind, epoch,
    connectionId) into the AAD; `openControl(raw, lane)` verifies it. A box
    sealed for one lane or epoch never opens on another: it throws like any
    forged box.
  - **Authorized and bounded.** Each end keeps the relay lane, the current
    direct lane and at most one pending lane, plus a monotonic epoch floor
    (the highest epoch ever registered). `registerControlLane(lane)` adds a
    new connection as pending (its epoch must exceed the floor, so a
    superseded or retired connection can never return at high-water 0; a
    previous pending lane is retired by it); `activateControlLane(lane)`
    makes it current on promotion and retires the old current one;
    `retireControlLane(lane)` drops a closed connection. Sealing for a lane
    that is not authorized throws; a box arriving on a retired lane is
    `stale`.
  - **Ordered handoff.** A sealed control box is handed to exactly one lane,
    in seal order (`sealControl` resolves in sequence order; send on
    resolution). A box sealed for a direct carrier that failed before sending
    is dropped and its content (ack, ping, repair) regenerated — it cannot be
    moved to another lane, since the lane is in its AAD. Signaling only ever
    uses the relay lane.
- **Message size.** After connect, both ends read `pc.sctp.maxMessageSize`. A
  carrier is promotable only if `remoteTransportCarrierFits(value)` is true,
  that is, the value is at least `REMOTE_TRANSPORT_MAX_MESSAGE_BYTES`. The
  RFC 8841 default of 65 536 passes; +∞ means unlimited.

### Loss recovery: an adaptation of RFC 9002

Loss detection, repair and probing are an **adaptation** of RFC 9002 (QUIC
Loss Detection and Congestion Control). Its estimator, thresholds, PTO
formula and constants are used with their RFC values, but the setting is
different, so the behaviour is not RFC 9002's. The differences:

1. **Receiver-driven.** The carriers are reliable, so the receiver detects
   loss and asks for it (`repair`); the sender never retransmits on its own.
   RFC 9002 runs at the sender.
2. **Timed from receiver evidence, not send time.** The time threshold starts
   when the receiver sees evidence that a record was sent (a later record, or
   `ping.sent`), not when the sender sent it (§6.1.2 measures from the send
   time of the lost packet).
3. **Retransmissions keep their record identity.** A re-sent record carries
   its original sequence; QUIC sends retransmitted data in new packets with
   new packet numbers. So a late original and its re-send are duplicates of
   one sequence, and an ack cannot tell them apart.
4. **Delivery commits reset the backoff.** `pto_count` resets when the
   receiver delivers (commits) a record, not when an ack arrives (§6.2.1).
5. **No congestion control.** Nothing from RFC 9002 §7 is used; sending is
   bounded by the byte window and the carrier's backpressure.

| RFC 9002 definition                                                                                        | Used here for                                                                                                           |
| ---------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| §5.3 `smoothed_rtt`, `rttvar`, `min_rtt`, `latest_rtt`                                                     | `RemoteTransportPathMonitor.rttSample`, fed only by matched pongs (a pong is immediate, so `ack_delay` = 0).            |
| §6.2.2 initial `smoothed_rtt` = kInitialRtt (333 ms), `rttvar` = kInitialRtt/2                             | A carrier with no sample; every carrier change returns here (RFC 9000 §9.4).                                            |
| §6.1.1 kPacketThreshold = 3                                                                                | A missing record is declared lost once a record 3 or more sequences later has arrived.                                  |
| §6.1.2 loss delay = kTimeThreshold (9/8) × max(`smoothed_rtt`, `latest_rtt`), at least kGranularity (1 ms) | A missing record is declared lost when the receiver's evidence that it was sent is that old (difference 2).             |
| §6.2.1 PTO = `smoothed_rtt` + max(4·`rttvar`, kGranularity) + `max_ack_delay`; ×2 per expiry               | Receiver: re-request of still-missing declared records (difference 4 for the reset). Sender: when to send a probe ping. |
| §6.2.4 up to two probes per PTO expiry                                                                     | The receiver re-requests at most the 2 lowest still-missing records per expiry.                                         |
| RFC 9000 §10.1 idle timeout = max(`max_idle_timeout`, 3 × PTO)                                             | `silent` demotion; incomplete-assembly eviction.                                                                        |
| RFC 9000 §13.2 ack after 2 ack-eliciting packets or `max_ack_delay` (25 ms, §18.2)                         | `ackDue`.                                                                                                               |

Not from RFC 9002:

- the **post-switch hold** of one PTO (`carrierFailed`) is a Mixdog
  optimization that waits for the receiver's resume ack; RFC 9002 prescribes
  nothing like it and only supplies the PTO as the wait;
- the **`no-progress`** demotion is a Mixdog application-progress policy
  (§5), bounded by the relay's existing 6 s.

### Sender (`RemoteTransportSender`)

- **Sequencing.**
  - Sequences are the box's own, assigned at sealing, before any carrier is chosen.
  - They must be contiguous; `push` refuses a hole.
- **Admission.**
  - Before sealing, check `canAdmit()`. It reserves room for a maximal record,
    so a box that was admitted can always be pushed.
  - A refusal before sealing (record or message size, window) leaves
    `nextSequence()` unchanged.
  - The window is in bytes only: the relay's per-leg queue bound, 8 MiB.
    Every record is charged at least one carrier message (65 466 bytes,
    `remoteTransportRecordCharge`), so at most 128 records are in flight
    (`REMOTE_TRANSPORT_MAX_RECORDS_IN_FLIGHT`), and tiny records cannot
    multiply per-record bookkeeping.
  - **Bulk** (media adapter records, `canAdmit({ stream, bufferedAmount })`):
    - admitted only while the carrier queue is at or below 1 MiB, the relay's
      threshold for shedding low-priority frames (`SKIP_PUSH_BUFFER_BYTES`);
    - all bulk together holds at most the window minus one maximal record
      (`REMOTE_TRANSPORT_BULK_OUTSTANDING_BYTES`), so one RPC or state record
      always fits;
    - each media stream holds at most 1 MiB, the relay's per-stream pause point
      (`MEDIA_PAUSE_BUFFER_BYTES`).
- **Retention.** Every box is kept, immutable, until an authenticated
  cumulative ack covers it.
- **Re-sending: never on a timer.** Carriers are reliable and ordered, so a
  record behind a slow queue is not lost. A record is re-sent only when:
  - its carrier failed (`carrierFailed`);
  - the receiver asked with `repair` (see **Loss recovery** below).
- **Probe (§6.2).** `probeDue(now, pto)` is true when records are sent and
  unacked and neither a send nor an ack happened for PTO × 2^`pto_count`; it
  doubles `pto_count`, and an ack advance resets it. The caller then sends one
  ping. Every ping (probe or keep-alive) carries `sent`:
  `probeThrough(carrier, bufferedAmount)`, the highest sequence whose bytes
  have certainly left that carrier's queue (bytes handed over minus
  `bufferedAmount`; framing makes it err low). This is how the receiver learns
  that a FINAL record was lost, which no later record can reveal.
- **Resume point at a carrier switch.**
  - `carrierFailed(carrier, now, holdMs)` holds re-sends for one PTO of the
    surviving carrier (`RemoteTransportPathMonitor.ptoMs()`; 1 024 ms before
    any sample). This hold is an optimization, not an RFC 9002 rule.
  - Meanwhile the receiver (`carrierChanged`) sends its ack at once: the
    delivered-through point plus selective `ranges` (RFC 9000 §19.3) of
    complete records it already holds.
  - The hold ends on an ack whose control sequence is newer than every
    control message observed before `carrierFailed`. That ack is taken as the
    resume point; it is not proof that the receiver sealed it after the
    failure. Only records above `through` and outside the ranges go out again,
    in sequence order.
  - `due(now, budgetBytes)` respects the carrier's room, which is the relay's
    backpressure on the relay carrier.
- **Expiry.** `expired(now)` is true when records are outstanding and no ack
  has advanced for 60 s (the relay's `INGRESS_WAIT_TIMEOUT_MS`). The caller
  must then end the session and fail unacked calls as ambiguous.

### Receiver (`RemoteTransportReceiver`)

This runs before decryption, inside a budget reserved before anything is
allocated: 8 MiB for records behind the head (the relay's per-leg queue
bound) plus the head reserve. Every candidate is charged like the sender's
records (at least one carrier message), and the reorder span is the same
128 records, so a flood of tiny forged records is bounded by bytes: about 128
of them, charged 8 MiB, however small they really are.

- **Binding.** A chunk with index 0 must contain a box header that names the
  sequence the chunk claims; otherwise `mismatch`. A completed assembly is
  checked again. A genuine box therefore never fills another slot, and
  `commit` can only ack the record that actually arrived.
- **Unauthenticated geometry.** Rival `total`s assemble side by side, at most
  2 per slot (the structural minimum: the genuine copy beside one forged one).
  A newcomer evicts the least advanced incomplete rival. An assembly silent
  for one idle timeout is swept (`sweep(now, monitor.idleTimeoutMs())`).
  Every discard or eviction is an explicit loss of that sequence.
- **Head-of-line reserve.**
  - The next required record has its own reserve: its candidates plus the open
    working set.
  - Later records share the rest (`REMOTE_TRANSPORT_FUTURE_BUDGET_BYTES`).
  - Forged future assemblies can fill only the future region, so the head
    record always fits.
- **Opening.** `next` returns the head candidate. The caller opens it (one at a
  time), then calls `commit` if it opened, or `discard` if authentication
  failed. A rival or the retransmission then refills the slot.
- **Acks** (RFC 9000 §13.2: after 2 accepted records or 25 ms).
  - An ack (`{v:1,t:'ack',through}`, sealed in the control domain) means
    "authenticated and accepted into the ordered stream". It does not mean
    "executed".
  - `acknowledge` accepts only objects produced by `readRemoteTransportControl`
    from an opened box. It refuses an ack beyond the highest sequence sent.
  - `ranges` (ascending, disjoint, above `through`, as many as fit one control
    box) name complete records the receiver has not opened yet. They are
    **hints**: they spare re-sends but never release a buffer.
  - A duplicate of a delivered record, or a carrier change, forces a re-ack.
- **Ordering of acks and repairs.** Acks and repairs may come on different
  lanes, so arrival order means nothing. Every authenticated control object keeps the
  control-domain sequence of the box it came out of.
  - `through` only moves forward, whatever order acks arrive in.
  - A repair stamps its record with its control sequence. A selective range
    from an ack sealed before that repair never marks the record held again;
    one sealed after it does.
- **Repair.** `{v:1,t:'repair',sequences}`: every sequence one `repairDue`
  round returned (ascending, distinct, at most 128), sealed as **one** control
  box. A repair round therefore always costs one box. Sequences never sent are
  ignored, not fatal.
- **Loss recovery** (`repairDue(now, monitor)`, `probe(sent, now)`):
  - A missing sequence is **declared lost**, and its repair requested once,
    when its copy was discarded or evicted here, when a record 3 or more
    sequences later has arrived (§6.1.1), or when the evidence that it was
    sent is at least the loss delay old (§6.1.2).
  - A sequence is declared at most once. Further discards and evictions of it
    change nothing, so a forger re-sending bad copies cannot bring repairs
    forward.
  - While declared records are still missing, each PTO expiry (§6.2.1,
    doubling per expiry) re-requests the 2 lowest of them (§6.2.4). Delivery
    progress resets `pto_count`.
  - **Repair budget:** at most one declared repair per sequence over the
    session, plus 2 per backed-off PTO. A ping overtaking data that is still in
    flight (the control channel is a separate SCTP stream) can cause a repair
    for a record already on its way; that costs one duplicate, which the receiver drops,
    and any repetition is bounded by the PTO backoff and the same budget.

### Application messages above the record layer

- A payload whose JSON fits in one record (1 MiB) is one record.
- A larger payload is split (`splitRemoteTransportPayload`) into consecutive
  `transport-fragment` payloads of `FRAGMENT_BYTES` (786 348): the largest
  multiple of 3 whose base64url plus the largest fragment envelope fits one
  record. The sender seals them back to back, with nothing between them.
- **Size cap, both directions: 64 MiB serialized** — the relay's
  `MAX_FRAME_BYTES`, so nothing the relay delivers today is refused. Larger
  messages are refused before sealing, as the relay refuses them today.
- `RemoteTransportMessageAssembler`:
  - restores the payload and parses it whole once complete, as a relay frame
    is parsed today;
  - **one large message per session**: it keeps one partial message at most,
    and treats interleaving or a gap as a protocol error;
  - **process-wide pool**: the first fragment reserves the declared size
    (count × `FRAGMENT_BYTES`) from `REMOTE_TRANSPORT_ASSEMBLY_POOL_BYTES`,
    64 MiB + 8 MiB — what the single relay uplink holds today, one frame of any
    size into an empty queue plus the per-leg queue bound behind it. An empty
    pool always admits one maximal message;
  - a first fragment that finds the pool full returns `wait`: nothing is kept,
    and the caller re-offers it, pulling no further records meanwhile, so
    backpressure reaches the sender through its window;
  - a large message with no fragment for 60 s (`INGRESS_WAIT_TIMEOUT_MS`) is
    `stalled`: the caller ends the session, and `close` frees the pool.
- These are **serialized-byte** bounds. They are not a bound on the parsed
  object, on processing lifetime, or on streaming attachments (see §4, known
  limits).
- Droppable traffic is coalesced or dropped before sealing, when `canAdmit()`
  is false.
- The PC's notice of a reply the relay refused as too large
  (`relayPayloadRejected`, from a `frame-too-large` naming the phone; phones
  after 1.5.10 pass over it, and it goes when no older one connects) is not
  droppable, and is outstanding one at a time per session: the next is told
  only once the one before it has entered the stream, and a refusal named
  meanwhile is not told again (`Wait::Notice`, `access/runtime.rs`). On the
  legacy channel it is outstanding until it is written to the leg.

**On a session with binary records** (§1):

- A record's packed plaintext (after inflate, when its first byte is the
  deflate tag `0x01`) is one of:
  - the JSON text of a whole message (it starts with `{`);
  - a **part** of a large message: `0x02 | u32 index | u32 count | bytes`,
    the bytes being `PART_BYTES` (256 KiB, the last part 1 to that many) of
    the message's UTF-8 JSON — no base64, no envelope
    (`split::prepare`, `remoteTransportRecords`);
  - a **media record**: `0x03 | u8 id length | id | frame`, the raw bytes of
    one `remote-media-crypto.ts` frame for media stream `id`. It replaces the
    `chunk` message;
  - an **attached message**, whole or as the bytes its parts carry:
    `0x04 | u8 path length | path | u32 head length | head | bytes`, a message
    whose one byte field travels raw (below, "Attached messages").
    None of these tags is a byte JSON text starts with, so the first byte
    decides.
- **Compression.** Whole messages are deflated as before (level 6, kept only
  when smaller). Parts are deflated at level 2: the fastest level whose blocks
  carry their own Huffman codes. Level 1 writes every block with deflate's
  fixed codes, which spend 8 bits on each base64 character, so it does not
  shrink base64 at all (§4). A media record is never deflated: the frame is
  ciphertext. An attached message is deflated, whole or part by part at level
  2, only when 16 KiB from its middle lose a tenth
  (`split::attachment_shrinks`, `plaintextShrinks`): text does, a picture, a
  video or an archive does not. Every compression runs **before** the sealing
  step — on the PC outside the coordinator's lock (`TransportSession::prepare`),
  on the phone outside the channel's sealing turn (`packRelayE2EEPlaintext`,
  then `encryptPacked`). Each record is compressed on its own, so any record
  can be opened alone, on either carrier, after a resend.
- **Reassembly** (`MessageAssembler::with_format`, `RemoteTransportPartAssembler`)
  keeps the fragment rules — one large message at a time, the same pool
  reservation (count × `PART_BYTES`), `wait`, the 60 s stall — but takes the
  part's bytes as they are: no JSON parse and no base64 decode per part, and
  the PC no longer parses a message of more than one record before handing it
  on (a media message always fits one record). A part other than the last is
  exactly `PART_BYTES`, and the last one is at most that, so a message never
  outgrows what its count reserved. A media record's id is a media id (1 to 64
  of `A-Za-z0-9_-`). Anything else ends the session.
- **The PC assembles no phone message.** Every phone message is delivered to
  a core, which closes the connection on a text frame above its
  `maxInboundFrameBytes` (256 KiB, `Limits::default`). The largest call a
  phone makes, a `blob/put` chunk of `maxBlobPutChunkBytes` (193,536 bytes),
  is sized to fit that frame as base64, and it crosses smaller still when
  attached. So a conforming phone's largest message is 256 KiB, which fits one
  record (1 MiB): it never sends a message in parts or fragments. The PC's
  sessions therefore take none (`AssemblyPool::for_phones`): a first part or
  fragment is refused before anything is reserved, and the session ends
  `protocol-error`. Per message, the bound is one record. Per device, it is
  nothing of the pool, over however many connections of its credential. Every
  other device's largest message needs no pool room at all. A phone that sent
  `0x02 | u32 0 | u32 256 | 256 KiB`, then one part every 10 s, used to hold
  64 MiB of the 72 MiB pool for 44 minutes, start again at once, and leave
  any other phone's message over 8 MiB waiting until its session ended. That
  phone's session now ends at its first part.
- **Stall and pool wait** (a receiver that takes large messages: the phone,
  and the Rust receiver that stands in for it in tests). The 60 s clock
  (`ASSEMBLY_IDLE_MS`) runs from a large message's last part, and also from
  the moment its first part found the pool full. The session waits that long
  at most, holding that one record and taking no further record, then ends
  `assembly-stalled`. In the Rust assembler, the same clock runs while a
  session is kept without a relay leg (§5 "Resume"), and taking the session up
  does not restart it. The phone's pool is its page's own, so its clock starts
  again when the session is taken up: a large reply cut by the gap still
  completes.
- **Progress floor (Rust assembler).** A gap under 60 s between parts is not
  enough: the message must also keep arriving at
  `ASSEMBLY_FLOOR_BYTES_PER_SEC` (25 kB/s) after 60 s of slack, or the
  session ends `assembly-stalled`. This is half the slowest supported path,
  the bench's `poor 150ms 3%` row, whose worst run moved 0.05 MB/s
  (`SLOWEST_PATH_BYTES_PER_SEC`). There, one 256 KiB part takes 5.2 s and
  earns 10.5 s. No assembly holds its pool longer than 60 s plus its size at
  the floor (64 MiB: 46 min). The PC itself never reaches this clock, since
  it takes no phone message in pieces.
- **Interleave rule (the PC's replies only).** The invariant: a message keeps
  its place unless it declares that it settles nothing but its own call. The
  only such message is a reply the PC attached (`split::Prepared::overtakable`).
  The PC attaches only the replies of the file reads that
  `attach::REPLY_FIELDS` lists: `transfer/readRange`, `projectFs/previewRange`,
  `visualize/command` `paneRange`, `paneFile` (when it carries the page) and
  `paneAssets`, `projectFs/previewFile` (when it carries a page or its files),
  and `blob/read`. Listing a read there
  declares that the phone hands its bytes to the call's own waiter, and that
  nothing else reads them or waits for them. Before each part of such a reply,
  or ahead of it whole (of one record or of several), the PC seals every
  one-record message queued behind it that keeps its place, in their order;
  attached replies keep their order among themselves. They wait to be packed in
  a queue of their own, so no message behind one waits for its deflate either.

  Everything else keeps its place, whatever its size, and so does a reply of
  any other method. The transport cannot see what a later message builds on.
  For example, `terminal/attach` answers a relay caller with a `replayCut`
  and no `subscription`, and the `process/outputDelta` notifications after it
  continue that replay. The phone publishes such a notification at once
  unless it already holds the tab, so one that overtook the reply would be
  drawn and then wiped by the replay. A reply that opens a subscription comes
  before that feed's notifications. A method the transport does not know is no
  exception either. Calls, notifications (such as a view snapshot) and
  attached calls keep their place too. A message a write gate holds (live
  view) is never overtaken and overtakes nothing. The receiver delivers each
  message when it completes, so a delta sent after an attached range reply is
  delivered before the reply is whole.
- **The phone overtakes nothing.** Every phone message keeps its place. A later
  one may depend on an earlier one without waiting for its answer: a cancel
  that names it, or a call the core runs on the same lane in arrival order. No
  conforming phone message is larger than one record anyway, because the core
  refuses an inbound frame above its `maxInboundFrameBytes` (256 KiB).
- **Large admission (PC).** A record of an overtakable reply (a part, or the
  whole reply when it is one record) is sealed only while the carrier queue is
  within the bulk bound above (`BUFFER_LOW_BYTES` on the relay) and the window
  is at most `LARGE_OUTSTANDING_BYTES` (half of it) full. The other half stays
  free for the messages that overtake it, so one of them waits behind at most
  about 4 MiB in flight plus one part, instead of the whole large message.
- An RPC whose ack never came is never replayed into a new session. It fails as
  ambiguous, and the new session's resync recovers state.

**Attached messages** (binary-record sessions only; `transport/attach.rs`,
`readRemoteTransportMessage`):

- **Format.** `0x04 | u8 path length | path | u32 head length | head | bytes`.
  `path` names the field as `member.field`, a field of one of the message's
  top-level members (`result.data`, `params.bytesB64`): 3 to 64 bytes of
  `A-Za-z0-9_` with one dot between two non-empty names. `head` is the
  message's JSON text with that field the empty string. `bytes` is the rest,
  at least one byte. The message stands for its head with the standard base64
  of the bytes in that empty string: exactly the text a session without binary
  records carries. Example, `{"id":1,"result":{"data":"AQID"}}`:
  `04 0b "result.data" 00 00 00 1d {"id":1,"result":{"data":""}} 01 02 03`
  (both ends test this vector).
- **Negotiation.** It is part of binary records (§1): both arrived in the same
  release, so no peer speaks one without the other, and nothing new is
  offered or declared. A session without binary records (an old phone, an old
  PC) carries every byte field as the base64 of today, byte for byte.
- **Which fields.** The PC lifts the bytes of the replies to
  `transfer/readRange`, `projectFs/previewRange`, `visualize/command`
  `paneRange`, `paneFile` and `paneAssets`, `projectFs/previewFile`
  (`result.data`) and `blob/read` (`result.bytesB64`) when the
  field holds a non-empty string of standard base64 written without escapes
  (`attach::ByteReplies`, by the call id the reply answers); anything else goes
  as its text. The phone attaches the first field of a top-level member that
  holds a `Uint8Array`, which only its client's `blob/put` hands over
  (`TransportWriter.sendValue`); any other byte field it writes as base64.
  The core and the desktop window see none of it: the PC hands the core the
  text an attached call stands for (`attach::splice`), and the core still
  answers in base64.
- **The phone.** An attached reply reaches the client with the field holding
  the bytes as a `Uint8Array` (a view of the opened record), which the readers
  take as they are: into the preview's or the download's buffer, a `Blob`, the
  media element's object URL. Only the native save bridge, whose messages are
  JSON (`native-file-save.ts`), gets them encoded, by the engine's
  `Uint8Array.prototype.toBase64` where it has one. A reader still takes base64,
  which a session without binary records and the desktop window give it.
- **Bounds.** An attached message is bounded as the text it stands for: its
  head plus the base64 length of its bytes is at most
  `MAX_APPLICATION_MESSAGE_BYTES` (64 MiB), checked before sealing on both ends
  and again on receipt. As a large message it is reassembled by the part rules
  above (one at a time, the pool, the stall, the progress floor).
- **Refused** (the session ends, as for a malformed part): a header cut short,
  a path that is not `member.field` or is over 64 bytes, a head length past
  the message, no bytes, a head that is not UTF-8 JSON whose member is an
  object holding the field as the empty string (the PC also refuses a member
  or a field named twice), or a text over the ceiling.
- **Unchanged.** The reply still matches its call by its `id`; its other
  fields (`version`, `offset`, `length`, `eof`, `size`, `mtimeMs`) are the
  head's, so version checks and resume offsets work as before. The overtaking
  rule reads the head, so a lifted reply is overtakable exactly as its text
  would be, and a write gate holds it as it holds any message. The session's
  `bulk-reads` line counts each reply as the bytes handed to the transport: the
  attached message's length when its bytes were lifted, its text's otherwise.

### Signaling (control domain, relay carrier only)

- `offer` (desktop → client), `answer` (client → desktop), `candidate`, `close`.
- Each one carries `v, sessionId, connectionId, generation`.
- The desktop always offers. It creates the `mixdog-transport` channel, mints
  `connectionId`, and raises `generation` with every offer. Anything below the
  current generation is stale.
- The client requests a new offer with `close{reason:'restart'}`.
- Offers and answers carry explicit `fingerprints`:
  - they must equal the SDP's `a=fingerprint` set;
  - after DTLS, the connected certificate must be one of them
    (`remoteWebrtcCertificateMatches`), or the peer is closed with
    `fingerprint-mismatch`.
- SDP, candidates and ICE servers are validated by the live view's exported
  parsers (`parseRemoteWebrtcSdp`, `parseRemoteWebrtcCandidate`,
  `parseRemoteWebrtcIceServers`). The SDP is first held to the control
  plaintext budget, because the shared parser allows 64 KiB.
- A parsed signal must serialize within one control box
  (`REMOTE_TRANSPORT_MAX_CONTROL_PLAINTEXT_BYTES`, 65 421 bytes). That includes
  the SDP, the fingerprints, and the ICE servers with their credentials.
  Senders check with `assertRemoteTransportControlFits` before sealing.
- ICE servers come from the desktop's TURN credentials. The policy is `all`.

### Media adapter (application-stream payloads)

`{type:'transport-media', op}` messages (`readRemoteTransportMedia`):

| Op             | Direction        | Fields                                                                    |
| -------------- | ---------------- | ------------------------------------------------------------------------- |
| `request`      | Client → desktop | `id, assetId, variant, range, enc`                                        |
| `cancel`       | Client → desktop | `id`                                                                      |
| `head`         | Desktop → client | `id, status` (200/403/404/405/412/416/500)                                |
| `chunk`        | Desktop → client | `id, frame` (base64url of one `remote-media-crypto.ts` frame, meta first) |
| `end`, `error` | Desktop → client | `id`                                                                      |

- On a session with binary records a `chunk` travels as a media record
  (`0x03 | u8 id length | id | frame`, §3): the frame's own bytes, never
  base64, never deflated. The page's media client hands them to the worker
  unchanged (`receiveFrame`); `public/sw-media.js` takes frames as bytes.
- These semantics are unchanged: the 64 KiB segment grid, the 1 MiB and 8 MiB
  windows, the authenticated `version`, and the lease and device checks.
- The session is the stream's own, so a request has no `sid`.
- At most 32 streams run concurrently.

What the worker (`public/sw-media.js`) does with the windows, on both lanes:

- It asks for the next window while 512 KiB of the open one are still to come,
  so a stream waits no round trip between two.
- A stream cut off (the direct path changed to the relay or back) is asked for
  again from its last byte, four times over some five seconds.
- A direct window silent for 10 s has the page that carries it asked
  (`probe`) whether it still does. The page answers `alive` itself, however
  slow the link is; without an answer in 5 s the page is gone, and the file
  goes on over the relay.
- A request whose URL names a version (`fv`) is answered by that version or
  with 412.
- It keeps what it streamed on the phone, in blocks of 256 KiB under the
  version the host names (`mediaVersion`, in the page's URL as `fv`, which the
  worker does not pass on). A block that is kept does not cross again, for a
  second opening, a seek back or a download of the same file. The files used
  longest ago go as each block past 512 MiB is stored. They are sealed with a key derived from the
  phone app's key store and the pairing (`heldMediaKey`), so a browser without
  that store keeps nothing, and they go with the PC (`clearHeldMedia`).
- At most 4 MiB of blocks wait to be stored, over all streams: one that comes
  while the phone's storage is that far behind is shown and not kept.

### Files in the panel and in previews

- **Pictures.** The page asks what the file is (`paneFile`,
  `projectFs/previewFile`) with `fit: {width, height, known?}`, the pixels of
  its screen. The host answers with the picture made for that box (WebP, or the
  file's own bytes up to 128 KiB) and the original's size, all in one round
  trip; for the version the page holds (`known`) it answers without the
  picture. The original crosses once the picture is drawn larger than the copy
  is, or is saved. An older host ignores `fit`: its pictures come as before.
- **Sound and video of a page.** The frame of a page can use neither the lane
  nor the worker, so its player gets a `MediaSource` the app feeds piece by
  piece (`remote-media-stream.ts`), an MP4 or QuickTime file by its own index
  (`mp4-fragments.ts`), one cut without encoding it again included. iPhones
  have `ManagedMediaSource` for it. It is read two seconds ahead before it
  plays and 30 seconds ahead while it does. What no player takes in pieces (a
  WAV, a track that starts late, a browser with neither source) is read whole.
- **What a page holds.** The built page holds its text, its fonts and pictures
  up to 16 KiB: only these count against the 64 MiB it may be. Any other
  picture, one of a stylesheet or a poster too, and every sound and video is
  asked for once the page is shown. Pictures past the first 16 MiB of a page
  are read once they are within a screen of what is shown or a script of the
  page asks for them, and stay. A page's file may be 256 MiB for a phone that
  says it takes that (`large`), 64 MiB for one of 1.5.10 or before.
- **Large files.** A file over 8 MiB that a page asks for, or a picture or
  sound that large inside it, comes in pieces of 4 MiB, each once the page
  takes it, all of one version. A file over 64 MiB
  the lane does not serve is read in pieces the browser may put on its disk.
- **One version.** What an answer tells of a file, its bytes and its lease are
  of one version: a file that changes meanwhile has the answer made anew,
  three times at most, then refused as changed.
- **Saving a pane's file** goes the way of any other download: progress, stop,
  going on after a lost connection.

## 4. Bounds and payload parity

Every constant, with its source, is in §10. This section covers what the
bounds mean for existing payloads.

| Class                                                                                                                                                        | Size         | Travels as                                            |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------ | ----------------------------------------------------- |
| Most RPCs, state patches, transcript pages (`REMOTE_TRANSCRIPT_TAIL_BYTES` 128 KB)                                                                           | ≤ 1 MiB      | One record                                            |
| Native file-save chunks (1 MiB raw, base64 ≈ 1.33 MiB)                                                                                                       | > 1 MiB      | 2 fragments                                           |
| File preview, page and download reads (4 MiB raw, base64 ≈ 5.6 MB)                                                                                           | 2–6 MB       | Fragments                                             |
| View baselines and snapshots (measured ≤ 243 KB) and the unbounded producers (uncached view frames, unbounded RPC results)                                   | Up to 64 MiB | Fragments, as one relay frame carries them today      |
| Anything above 64 MiB from the PC                                                                                                                            | —            | Refused before sealing, as the relay refuses it today |
| Media lane: one media-crypto frame (≤ 64 KiB + 32 B, ≈ 87 KiB as base64)                                                                                     | —            | One `chunk` record each                               |
| Every phone message: its calls, its uploads as `blob/put` chunks of `maxBlobPutChunkBytes` (193,536 B raw), and any larger field (prompt attachments among them) as `blob/put` chunks it names by `$blobRef` (`core-direct/sized-call.ts`) | ≤ 256 KiB (`maxInboundFrameBytes`) | One record; a phone message in fragments or parts ends its session at the first one (§3) |

The table is the session without binary records. With them a large message
of the PC travels as parts, a media frame as a media record, and the byte
reads above as attached messages: their bytes raw, in one record up to 1 MiB
and in parts beyond. A phone's `blob/put` crosses as an attached message of
one record (§3).

Measurement behind "measured" (`~/.mixdog/data/daemon.log`, 2026-10-27): 49
`[mixdog-remote-meter]` windows, largest per-lane mean frame ≈ 96 KiB
(`viewBaseline`), largest single-frame sample 78 KiB; 34
`[mixdog-remote-first-transcript]` samples, largest 243 KB; no oversize
refusal.

**Known limits shared with the legacy path (follow-up, not this release).**

- Parsed-object size: a 64 MiB message is parsed whole, and its object graph
  can be several times larger than its bytes (a probe of 700 k empty objects
  reserved 15.7 MB and retained 44.8 MB). The relay path parses a 64 MiB frame
  whole today in the same way.
- Processing lifetime: nothing bounds how long the application keeps a parsed
  message.
- The unbounded producers above (uncached view frames, unbounded RPC
  results) should become paged or streamed results.
- Media adapter buffering on the phone: the phone's stream acknowledges media
  records as soon as they are accepted into the ordered stream, whether or not
  the element reads them, and there is no phone → PC credit message. A stalled
  element can therefore leave up to one window per stream buffered in the
  service worker: 1 MiB for media (`MEDIA_WINDOW_MAX_BYTES`), 8 MiB for a file
  download (`DOWNLOAD_WINDOW_MAX_BYTES`), with at most
  `REMOTE_TRANSPORT_MAX_MEDIA_STREAMS` (32) streams. On the HTTP lane the
  relay pauses the producer once 1 MiB sits in its response buffer
  (`MEDIA_PAUSE_BUFFER_BYTES`). Accepted as a known bound for this release.

Without binary records a fragmented message holds back later application
messages in its direction until its last fragment is sealed, as a single relay
frame does. With them, only an attached reply of the four byte-range reads
(`attach::REPLY_FIELDS`) is overtaken by the one-record messages sent after
it. Every other large reply of the PC keeps its place, whether or not it opens
a subscription (§3, interleave rule). Control traffic (acks, pings, signaling)
is not affected either way.

**What a 2 MiB chunk of incompressible bytes costs**, deflate negotiated: the
chunk as base64 inside a reply (2 796 233 B of JSON text), and a media window
of 32 frames (2 098 176 B). Wire bytes are the carrier bytes of the sealed
records, from `tests/it/transport_binary_records.rs` (Rust, both sides) and,
for the phone's own deflate, from
`renderer/remote-transport-binary-records.test.mjs`. PC milliseconds are the
Rust `prepare` of the ignored measurement
`deflate_settings_for_the_parts_of_a_large_message` on a dev build, whose
dependencies are optimised. Phone milliseconds are a proxy: Node's
`DecompressionStream` (zlib, as the browser's) on the same records, with the
parses and base64 steps the phone runs. The phone sends no message of this
size: its largest is one record (§3).

| Path                      | Records          | Wire bytes | PC ms               | Phone ms       |
| ------------------------- | ---------------- | ---------- | ------------------- | -------------- |
| PC → phone (reply)        | fragments today  | 2 640 700  | 54.0 (send)         | 25.4 (receive) |
| PC → phone (reply)        | parts            | 2 107 782  | 34.2 (send)         | 18.0 (receive) |
| PC → phone (media window) | `chunk` messages | 2 112 700  | base64 + deflate 6  | base64 decode  |
| PC → phone (media window) | media records    | 2 101 184  | none (sealing only) | none           |

The level of the parts' deflate, measured the same way for the parts of the
base64 reply and of a compressible JSON reply of the same size (bytes after
deflate; deflate and inflate ms in Rust):

| Setting          | Base64 reply               | Compressible JSON          |
| ---------------- | -------------------------- | -------------------------- |
| level 1          | 2 792 181 B, 19.0 / 5.7 ms | 866 075 B, 5.7 / 3.2 ms    |
| level 2 (chosen) | 2 106 119 B, 31.3 / 6.0 ms | 604 231 B, 8.6 / 3.2 ms    |
| level 3          | 2 106 119 B, 34.8 / 5.8 ms | 559 736 B, 11.5 / 3.0 ms   |
| level 6          | 2 106 119 B, 36.6 / 6.0 ms | 442 728 B, 38.4 / 2.5 ms   |
| Huffman only     | 2 105 805 B, 9.7 / 5.9 ms  | 1 523 284 B, 10.0 / 5.9 ms |

Level 1 is zlib-rs's quick deflate (flate2's `Compression::fast()`), which
writes only fixed-code blocks; level 2 is the cheapest that entropy-codes
base64 and still finds the repeats of JSON. Huffman only is faster on base64
but gives up those repeats, and a part's content is not known in advance.

The byte-carrying RPCs (`transfer/readRange`, `projectFs/previewRange`,
`visualize/command` `paneRange`, `blob/read`, `blob/put`) keep their bytes as
base64 inside JSON in their own format, which the core and the desktop window
speak. On a binary-record session the transport carries those bytes raw as an
attached message (§3) instead: no base64 on the wire, no JSON escaping,
and deflate only for bytes that shrink. Measured for a 2 MiB range of
incompressible bytes in a reply and in an upload, both on a
binary-record session with deflate negotiated. The upload rows are the cost
per byte at the reply's size; a phone's real upload is one `blob/put` chunk of
at most 193,536 bytes, one record the PC takes whole (§3). PC: `tests/it/transport_attachments.rs`
`what_a_two_mebibyte_range_costs_as_base64_parts_and_as_an_attached_message`
(ignored, dev build, dependencies optimised): `prepare`, or `attach::lift` and
`prepare_attached`, to send; unpack, reassembly and the splice to receive. The
core's own base64 of the bytes is the same either way and is not counted.
Phone: `renderer/remote-transport-binary-records.test.mjs` with
`MIXDOG_TRANSPORT_MEASURE=1` (Node 22), through the real peer, AES-GCM
included. Receive runs from the records on the relay to the page's bytes.
Send runs from the client's frame to the records on the relay, base64 and
the frame's text included for the base64 row. Fastest of three; a second run
of the phone's send measured 6.2 to 6.7 ms attached.

| Path                | Format         | Wire bytes | PC ms          | Phone ms              |
| ------------------- | -------------- | ---------- | -------------- | --------------------- |
| PC → phone (reply)  | base64 parts   | 2 107 869  | 33.9 (send)    | 30.9 (receive, bytes) |
| PC → phone (reply)  | attached       | 2 098 716  | 3.9 (send)     | 6.7 (receive, bytes)  |
| Phone → PC (upload) | base64 parts   | 2 107 865  | 7.0 (receive)  | 77.8 (send)           |
| Phone → PC (upload) | attached       | 2 098 766  | 2.1 (receive)  | 2.5 (send)            |

Every conversion wins on both ends and is kept. The one place the phone needs
a string again is the native save bridge, whose messages are JSON: the base64
reply was handed to it as it came (23.6 ms from the relay), the raw one is
encoded for it, 7.1 ms with a native encoder (`toBase64`, Buffer in Node) and
63.5 ms with Node's `btoa`, which is not the browser's. `base64Encode` takes
the engine's `toBase64` (Chrome 140, Safari 18.2) and falls back to `btoa`;
the PC's 30 ms saved per 2 MiB stands either way.

## 5. Lifecycle

1. **Setup.**
   - After `e2ee-ready` and its confirmation, the relay carries all records
     while the PC's coordinator opens a direct peer connection and offers it.
     The peer connections run in the core daemon (§3, "Where the carrier
     runs"), so the direct carrier needs no desktop app or window running.
2. **Promotion.** All of these must hold before new sends use the direct carrier:
   - the certificate matches the signaled fingerprints;
   - both channels are `open`;
   - `remoteTransportCarrierFits(pc.sctp.maxMessageSize)`;
   - one ping/pong round trip has completed on it since it last became
     healthy (path validation, RFC 9000 §8.2).

   There is no promotion hold-down: no standard defines one, so the earlier
   6 s → 300 s ladder was removed. A flapping path costs one stall detection
   (at most the 6 s bound) and one resume per cycle.

   On promotion, `RemoteTransportPathMonitor.reset` clears RTT and progress
   state (RFC 9000 §9.4), and `receiver.carrierChanged` sends the resume ack.
3. **Demotion.** A demotion happens only when progress stops
   (`RemoteTransportPathMonitor.stalled`), or on a hard failure:
   - `silent`: no authenticated inbound for the idle timeout,
     max(6 s, 3 × PTO) (RFC 9000 §10.1);
   - `no-progress` — an **application-progress policy**, not an RFC rule:
     records outstanding, and for the relay's existing 6 s bound
     (`DESKTOP_HANDSHAKE_STALL_MS` + `DESKTOP_LIVENESS_PROBE_MS`, the same
     source as `silent`) since that work
     became outstanding (`outstanding(bytes, now)` after every push and ack)
     neither an ack advance nor an actual `bufferedAmount` decrease. An empty
     queue is not progress: pongs arriving over an empty queue while the
     cumulative ack stands still is `no-progress`;
   - the channel closes or fails, or ICE fails.

   A record's age is never a trigger. A slow uplink with 1 MiB queued is
   healthy while it drains.

   Then `carrierFailed(direct, now, relayMonitor.ptoMs())` runs, the receiver
   calls `carrierChanged`, and the reason is logged.
4. **Recovery.** An ICE restart (a new offer, `generation + 1`) or a new peer
   runs in parallel. Traffic stays on the relay until the next promotion.
5. **Revoke and session replacement.**
   - A revoked device, a new handshake on the leg, `client-left`, or record
     expiry closes the peer and drops both stream cores.
   - Unacked RPCs fail as ambiguous.
   - A connection the core closes (an `initialize` refusal) ends once the phone
     has acknowledged what the core wrote before it, or after 15 s. A revoke, an
     unpair and a shutdown end it at once.
6. **Mobile suspension.**
   - When the page becomes hidden, it sends `setForeground(false)` first, then
     `close{reason:'suspended'}`. A resumable session is then kept (item 7);
     any other session closes its relay socket as before.
   - The desktop counts a leg as foreground only while it has authenticated
     liveness within `FOREGROUND_STALE_MS`.
7. **Resume.** A ready transport session outlives its relay leg (background, a
   lost network, a Wi-Fi ↔ cellular switch) when both ends declared `resume`.
   The PC offers `resume` in the challenge with `transportWebrtc`, and the phone
   echoes it in the hello, so the transcript covers both.
   - **Kept.** When the leg ends, the PC parks the session
     (`relay_detached`): the direct carrier closes, nothing is sealed or
     written to the relay, and no timer runs. The PC assembles no phone message
     (§3), so a kept session holds no assembly room. The PC never delivers part
     of a message: a phone message in parts ends the session at its first part.
     The phone's resume is then refused, its client reconnects in
     full, and the call fails visibly (see "What a failed resume does to a
     call" below). Unacknowledged records stay retained, and the phone parks
     its side the same way. The client sees no close: its sends are sealed and
     wait in the stream. A message the PC's core sends meanwhile is not sealed
     until the session is taken up, so the records a resume replays are only
     those in flight when the leg ended, and no media record is admitted.
     Nothing handed over while the session is kept, or waiting when it was
     kept, is dropped, terminal output included, even when its packing ends
     after the resume; and nothing at all is dropped until the phone has
     acknowledged the last record of those (`Coordinator::drops_forbidden`).
     The phone resyncs nothing after a resume, so a message it is never sent
     would be a hole it cannot see.
   - **The core is never left waiting.** The bridge goes on reading the kept
     session's core connection for the whole stay (`Bridge::set_away`), so no
     reply, server request or app event waits in the core for a phone that is
     away, and no other client's request queued behind one waits either. What
     it reads goes to the kept session, which holds it unsealed, and each
     frame's place in the bridge's room is given back once the session has it.
     Every byte a kept session holds is counted once, from the moment the
     bridge reads it until it is acknowledged: the bridge counts it until its
     hand-over, and the session from the hand-over on (packing, queued,
     retained), the count passing from one to the other in one table step
     (`PhoneSink::hand_over_counted`, `TransportSession::hand_over`). That
     hand-over is where the budget of all kept sessions together (below) is
     enforced, before the message waits to be packed.
     If a frame still finds no room in the bridge, the kept session is closed
     at once rather than leave the core waiting until the phone's return. The
     bridge answers the core's pings by reading.
   - **Threads and the app feed wait in the core's writer.** The in-process core connection is
     told that its phone is away (`Upstream::away_core`,
     `ConnectionWriter::set_away`), and holds back the frames of the threads
     the phone follows and of the app feed; everything else is written on. A thread's lane holds
     what the phone misses until that is more bytes than the thread's last
     snapshot (`Lane::snapshot_is`), at once when it already held more as the
     phone left, and from there nothing (it lags). What the lanes hold counts
     toward the budget of all kept sessions together (below), weighed at the
     same steps (`Bridge::held_bytes`). On the
     phone's return a lane that still holds its frames writes them all, in
     order, and a lagged one is written one snapshot taken then: the current
     state, whichever is fewer bytes. A phone that comes back on a new
     connection is answered by the same rule (`CoreFeed::attach`: a replay
     from the ring, or a snapshot once the missed frames are more bytes than
     the last one). The app feed never lags: of a conversation's list row and
     of a section's value the writer keeps the last frame only
     (`latest_wins.rs`), every other frame of the feed whole, and a frame kept
     after others were left out covers their positions (`feed.from`, so only
     for a phone that announced `feedRanges`). An answer queued meanwhile
     takes the app frames before it along. A WebSocket to a server core has no
     such signal: its kept session holds every frame.
   - **What a kept session keeps.** Its identity (credential, session id,
     resume key, open generation), its channel's keys and every sequence and
     control-lane high-water mark, the records retained unacknowledged, the
     phone's records held out of order (already selectively acknowledged, so
     the phone no longer has them), every message the bridge took from the core
     for it, and its core connection with that connection's subscriptions. The
     phone neither re-initializes nor re-subscribes after a resume
     (`relay-session.ts` `resumeFrame`, `phone-boot.ts` `resumed`): its request
     ids, subscription ids and feed positions are that one connection's, and a
     missing message is a feed gap, which its client answers by dropping the
     link. None of these can go while the session stays resumable.
   - **Its core connection.** A session is kept, and taken up, only while its
     core connection counts as live (`Bridge::core_live`, asked in the table
     step that keeps or takes it up): the dial to the core succeeded, the
     connection's end was not seen, and would be. A kept session whose
     connection stops counting is closed at that moment and what it holds is
     released (`PhoneSink::core_not_live`, on every change: the connection's
     end, a new target core, a hold described above or below). Before the dial
     completes there is no connection: a leg that ends then closes the session,
     and a resume then is refused. The in-process connection says it began to
     end apart from what it still holds (`Upstream::end_signal`, the connection
     writer's close), so its end is seen at once. A WebSocket to a server core
     has no such signal: its close comes behind the replies the bridge has not
     read, and a write that succeeds proves nothing. So the moment the bridge
     holds a reply it has no room for on such a socket, the connection stops
     counting: a kept session is closed then, one still on its leg is not kept
     when the leg ends, and a resume is refused. Nothing more is read or
     buffered to find out.
   - **What this means for a kept session, whatever the core.** It survives
     the phone's absence while what the core sends for the phone fits what kept
     sessions may hold together, and while the frames the bridge handed over
     before the leg ended, which keep their place in its room until the stream
     takes them, leave room for the next. Once either fails, as a long download
     soon does, the session is closed (past the budget, oldest first): the
     phone reconnects in full on its return, calls in flight are settled as
     below, and the download starts again. The same happens if the phone
     leaves or returns while its core connection is still being dialed.
   - **What a failed resume does to a call.** A call in flight when the
     session ends fails as `connectionLost`, unless it is a mutation with an
     `opId`. Such a call waits for the reconnect, which asks the core
     `op/status` for its scope (`client.ts` `reconcileScope`, `settle`), and
     settles by the answer. `applied`: it resolves with the stored result,
     so it is not sent again. `rejected`: it fails with the stored error.
     `inProgress`: it is sent again with the same `opId` and attaches to the
     running execution. `notApplied`: it fails as `opNotApplied`, the one
     answer after which repeating it is safe. Any other answer, or an
     `op/status` that fails other than by the connection ending, fails it as
     `opOutcomeUnknown`.
   - **Taken up.** The phone dials a new leg at once, or at its wake. On the
     leg's fresh challenge it sends, in clear,
     `e2ee-resume{challenge, session, proof}`, where `proof` is
     `HMAC(resumeKey, "mixdog-relay-e2ee-v1\0resume\0client\0<session>\0<challenge>")`.
     The PC answers `e2ee-resumed` with the `server` proof over the same
     words, and the phone checks it before anything of the session goes on
     that leg. The PC takes the session up only in the step that queues that
     answer on the leg, ahead of every record the session writes there: room
     for it is taken in the leg's queue before the proof is weighed, so a
     resume is either answered or not taken up (the session stays kept). The
     session is its kept open's, and that open leaves the background it was
     kept in. Then both ends attach the relay as a carrier change: resume
     ack at once, and unacknowledged records go again from it (or one PTO).
     Each message, in both directions, is delivered once and in order. The
     client never re-initializes or re-subscribes, so only what changed during
     the gap is sent. The direct path is negotiated again in the background:
     the PC writes its offer and its first candidates on the relay ahead of
     the records it kept, and until its candidates are complete or the path is
     open it keeps at most `SIGNALING_WINDOW_BYTES` unacknowledged on the
     relay, so a late candidate does not wait behind a backlog.
   - **What is still owed.** Back in front, the phone asks the core where its
     feeds stand (`feed/heads`) and keeps the session once it has them all
     (`phone-view.ts` `wake`, `client.ts` `confirmFeeds`). The answer's place
     among what arrives decides: what came before it counts. A feed that is
     gone, or at another epoch than the core's, is lost, and the session is
     given up. One the core is only ahead on is still owed (the answer may
     pass the snapshot of a thread that fell behind): the phone asks again, at
     once and then after pauses of 250 ms doubling to 4 s, while the threads
     that owe nothing already show. An owed feed counts as lost once it did
     not move for 20 s of such pauses, and a scoped one (a terminal's output,
     which alone may be dropped) after the first pause. A question fails
     once 25 s pass (the 20 s a call has, and 5 s) in which nothing new came
     from the core, so a backlog may take as long as its line needs. A dead
     link is therefore given up at most 50 s after the last thing it brought,
     plus the pause it died in; on the relay leg, whose silence is watched as
     below, that is the leg's allowance and 2.5 s, plus the pause.
   - **Keys and sequences.** No key is derived, used again or restarted. The
     record sequences and the control lanes' high-water marks go on from where
     they were, so no nonce repeats. The resume key only makes the two proofs.
   - **A leg that goes silent in front.** A socket can die with no close. The PC
     pings the relay leg every 2 s, so while a request waits, a resumable
     session's leg on which nothing arrived for 5 s is probed
     (`relay-session.ts` `watchSilence`), whatever arrived since the request
     left: a restore after a full reconnect waits on requests of the client's
     own, which no call watch covers. The watch, and its one timer, exist only
     while a request waits on a visible page. Any frame in the next 2.5 s
     proves the leg, else the session is kept and resumed on the next one.
     Without a relay leg the page counts the link as down
     (`markRemoteLegLost`).
   - **One allowance for a slow line.** A probe a waiting call sent (this
     watch, a silent or overdue call) or a focus gives the leg up only once
     nothing came for the session's `allowance` and 2.5 s more. The allowance
     is 5 s, and each leg given up as silent doubles it up to the keepalive's
     35 s, so a line whose single frames take longer gets them on a later leg.
     It is 5 s again once a full 64 KiB frame crossed in that time, or
     everything asked was answered with no longer silence between, or the page
     was hidden. The requests' own time limits do not stretch with it.
   - **A return to the front.** Its probe asks for 2.5 s alone, whatever came
     just before the page was hidden. It comes once per return, and a leg it
     gives up does not count as silent, so a slow line loses at most that one.
   - **Refused.** The PC answers `e2ee-resume-refused` when it keeps nothing
     for this proof. That covers another credential, a proof over another
     leg's challenge or session, a second try on one leg, an unpaired or
     revoked device, a session past its window, and one whose core connection
     does not count as live. The leg's challenge then takes a full hello:
     today's reconnect. A forged `e2ee-resumed` ends the session on the phone,
     and the unproven leg is closed.
   - **Bound: 10 minutes** (`RESUME_WINDOW`, `access/runtime.rs`), and only
     the newest kept session of a credential: the others are closed in the
     table step that keeps it, so a resume of one comes wholly before (it is on
     its new leg, and stays) or finds it gone. That bounds what a kept session
     holds on the PC: its stream state, at most the retained window of
     unacknowledged records, what the bridge took from the core for it and what
     the core's writer holds back for it. All
     kept sessions together hold at most `PARKED_BYTES` (32 MiB, four replay
     windows, `clients/table.rs`): the step that keeps a session, and each
     frame's hand-over to a kept session, close the sessions kept longest ago
     that hold anything until the rest fit, counting that frame once;
     one that holds nothing is not closed for it. The phone keeps no socket and
     no radio for it. Its five-second keepalive interval keeps firing but does
     nothing while the session is kept (`relay-session.ts` `keepaliveTick`),
     and is cleared only
     when the session ends (`stopTimers`). A backgrounded mobile app is
     frozen within seconds to minutes and its sockets are reclaimed, so a
     longer window would mostly hold sessions no phone returns to. Past the
     window the PC closes the session, and a proof that arrives after it is
     refused even before that close has run. The phone's resume is refused and
     it reconnects in full from its feed positions.
   - **Slots.** At most 64 opens on a relay leg, pending or established
     (`MAX_CLIENTS`, `clients/table.rs`); a further open is closed with
     `remote client limit reached`. A kept session has no leg and does not
     count: a returning phone arrives on a new leg, and a slot taken by kept
     sessions would refuse it the challenge it proves itself on. Kept sessions
     have their own bound, 64 (`MAX_PARKED`): the step that keeps one past it
     closes the one kept longest ago. A live leg is never refused for a kept
     session, and a new leg gets only a challenge until it proves a session
     or completes a full hello. The table holds at most 128 opens.
   - An unpair ends a kept session at once, and so does a full handshake of the
     same credential (the phone gave it up), chosen and closed in one table
     step as above.
   - **Mixed versions.** An older PC never offers `resume`. An older phone
     never declares it, and the PC closes its session at the leg's end. Either
     way the pair reconnects exactly as before.

**Fallback order:** direct → TURN (reported as `turn`/relayed) → relay carrier.
TURN is not final: while the selected pair is a relayed one, the PC checks the
direct pairs and moves to the first that answers, on the same DTLS transport,
without an offer and without a new allocation (the log names it
`path=direct reason=pair-moved`). It checks each pair once a second for ten
seconds, then half as often each time, and after 136 s no more: a path that
opens within the ten seconds is taken within about a second, a later one before
as much time again has passed. After that only a new candidate or a new offer (a
network change) starts the checks again, and each check of the phone's own on
the pair is answered with one of the PC's, at most one a second. The
PC takes at most 32 candidates of one connection and ignores the rest
(`native/core/vendor/rtc-ice/MIXDOG.md`).

## 6. Rollout

1. **Relay.** No protocol change; it must never drop transport frames.
2. **Phone page.** `helloFields` and `confirmHandshake` are wired. The phone has
   no switch of its own: it opts in (`remoteTransportOptIn`,
   `renderer/remote-transport-peer.ts`) only when the challenge it received
   offers `transportWebrtc` with `binaryFrames` and the page has
   `RTCPeerConnection`. The relay-served page is shared by every user, so this
   keeps a PC that does not offer (an older one) exactly as before: its phone
   never opts in (its hello, proof and frames are the legacy ones). No consent
   prompt is added: the transport adds no authority (same E2EE session, the
   relay stays the fallback).
3. **PC.** The direct transport is the **default**, with no option or switch.
   The core daemon always runs the peer connections itself (§3, "Where the
   carrier runs"; no app window takes part), and the challenge carries
   `transportWebrtc: 1` (with binary frames). Direct comes first; if no direct
   path can be established, or it fails later, the session stays on or returns
   to the relay (§4), as it does today. A `developer.directPhoneConnection`
   value left in an older config is ignored.

Mixed pairs stay legacy: an old PC never offers, so a new phone never opts in;
a new PC serves an older phone a legacy session (§1).

## 7. Diagnostics (never content)

Per session:

- the path (`relay` | `direct` | `turn`) and the last promotion or demotion reason;
- bytes sent and received, and the part that moved on a direct carrier
  (`directBytesSent` / `directBytesReceived`);
- queue depth and outstanding bytes;
- retransmits;
- receiver duplicates, discards, evictions, and head and future bytes.

Log lines (prefix `[mixdog-remote-transport]`):

- **PC** — `session=<8> offered=1 negotiated=0|1` per phone handshake (did the
  phone take the offer); `path=direct|turn reason=channel-open` and
  `path=relay reason=…` on every promotion and demotion; `carrying path=direct`
  once, at the first application record written to a direct carrier;
  `ended … tx= rx= direct-tx= direct-rx=` when the session ends (the direct
  share is what really moved on the direct path); `direct-closed …` when a
  direct carrier ends, whose `sctp=` field tells how fast its association
  sent: `cc:` the congestion control, `delivered:` payload bytes the phone
  acknowledged, `rate:` the measured delivery rate in bytes/s, `busy-ms:` how
  long anything was in flight and `dry-ms:` how much of that nothing waited to
  be sent although more could have left. The daemon has no
  diagnostics file, so these lines also reach the app as the
  `remote-transport-log` desktop event and are written to
  `%APPDATA%\mixdog-desktop\logs\desktop-diagnostics.jsonl` as
  `{"event":"remote-transport-pc","line":"…"}`.
- **Phone** (its browser console, `chrome://inspect` / Safari Web Inspector) —
  `session=<8> offered=1 opt-in=0|1 negotiated=0|1`, the same `path=` lines,
  `carrying path=…` and `ended tx= rx= direct-tx= direct-rx=`.

## 8. Routing inventory

**PC↔PC.**

- "Connect to another PC" loads the relay-served web app in a sandboxed window
  (`main/remote-host-windows.ts:118-169`). That is the phone renderer, so it
  uses the phone seam.
- The host's peer host is always the offerer and never needs to answer.
- These stay on the relay:
  - the hook leg (`apps/relay/server.mjs:738`);
  - feedback (`main/feedback-client.ts:5`);
  - revocation.

**Phone writes and requests.**

| Site                                                            | Class                |
| --------------------------------------------------------------- | -------------------- |
| `public/sw-media.js:200,361`                                    | Media lane → adapter |
| `remote-file-preview.ts:697` (Range probe)                      | Media lane → adapter |
| `push-notification-bridge.ts:110,289,323,445`                   | Relay                |
| `registerNativePush`                                            | Seam                 |
| `remote-shim-pairing.ts:81`, `remote-pairing-screen.ts:241,302` | Relay                |
| `public/sw.js:191`, `sw-shell.js:102-175`                       | Relay                |

**PC side.**

- The relay envelopes stay on the relay.

**Foreground.**

- It is set by the phone's `setForeground` and `setScreenSessions` calls.
- There is no time-based expiry today. A leg stops counting only when it leaves
  the registry:
  - when the socket closes;
  - when the relay sweep runs (`server.mjs:784-805,864`);
  - when suspension runs after the 30 s grace.
- `setForeground(false)` is sent only by the installed web app.

**Ceilings, keys and framing.**

- Relay `relay-transport.mjs`: `MAX_FRAME_BYTES` 64 MiB (`:13`), undeclared
  capacity 64 KiB (`:44`), queues 8 MiB (`:198-199`).
- Desktop side: `RELAY_DEFAULT_MAX_FRAME_BYTES`.
- Keys: the channel key uses HKDF info `…\0key\0…`, media `…\0media\0…`, and
  transport `…\0transport\0…`.
- Media framing (`remote-media-crypto.ts`): `u32 len | nonce | ct`, 64 KiB
  segments.

**References (structure only).**

- A port-forward mux uses a fixed 64 KiB frame cap. It validates each packet
  before buffering, and the receiver grants credit windows that the sender
  never exceeds.
- This contract uses the same shape. No code was taken.

## 9. Scope table

**Protected paths. No stage edits them:**

- `apps/desktop/src/shared/remote-webrtc.ts`
- `apps/desktop/src/main/remote-webrtc/**`
- `apps/desktop/src/renderer/remote-webrtc-*`
- `apps/relay/deploy/coturn/**`
- `apps/desktop/src/main/secure-desktop/**`
- `native/**`

**Stage 0 files are frozen** for the stages below. A needed change goes back to
the contract owner.

Every path is listed explicitly; no stage owns a glob. Paths are relative to
`apps/desktop/` unless rooted otherwise.

| Stage                        | Exclusive files                                                                                                                                                                                                                     | Done when                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| ---------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0 Contract                   | `src/shared/remote-transport.ts`, `src/shared/remote-transport.test.mjs`, `src/shared/remote-e2ee.ts`, `src/shared/remote-e2ee-compression.ts`, `src/shared/remote-e2ee-transport.test.mjs`, `docs/remote-transport.md` (repo root) | Parsers, handshake binding (the flag stripped or added on both legs, `binaryFrames` flipped), domains, stream core (no timer re-send, resume point, repair, acks and repairs ordered by control sequence in both arrival orders, RFC 9002 loss declaration and PTO probes with backoff kept across discards and evictions, the sender PTO probe and `ping.sent` for a lost final record, one large assembly per session and the process pool), path monitor (RFC 9002 estimator, idle timeout, persistent congestion; an empty queue is not progress), bulk credit, carrier size gate and fragments are unit-tested. Both typechecks pass. SDP, candidate and ICE-server validation is imported from `remote-webrtc.ts` (`parseRemoteWebrtcSdp`, `parseRemoteWebrtcCandidate`, `parseRemoteWebrtcIceServers`), with the SDP first bounded to the control plaintext budget.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| 1A Main coordinator          | `src/main/index.ts`                                                                                                                                                                                                                 | (1) Transport-mode boxes go through split → `canAdmit` → seal → sender, and carrier messages go through receiver → open → commit or discard → assembler. (2) A pre-seal refusal leaves `nextSequence()` unchanged (tested). (3) The transcript confirmation: every `e2ee-ready` of a server that offered carries `handshakeConfirmation()`. In a transport session it is app record 1, sent through the sender core as an `MXT` kind-1 record on the relay, with nothing sealed in the app domain before it; otherwise the legacy `e2ee-ready` (§1) (tested). (4) Acks, repair rounds and pings are on the control domain; control boxes are handed to their lane in seal order and opened with `openControl(raw, lane)` (`relay` or `direct:<connectionId>`); a box sealed for a direct carrier that failed before sending is dropped and regenerated, never moved to the relay; signaling only uses the relay lane (tested). Control-lane lifecycle: `registerControlLane({kind:'direct', epoch, connectionId})` when a new connection's offer is sent (1A) or received (1C), with epoch = that offer's `generation`; `activateControlLane` on promotion; `retireControlLane` when the connection closes; nothing on an ICE restart (same `connectionId`); every `sealControl(value, lane)` names the lane the box will be sent on (tested: a retired epoch is refused, churn stays bounded). A pong is accepted only if it matches a locally timed, outstanding ping id sent on the CURRENT carrier, and each id is consumed once; unsolicited pongs, repeats and pongs that arrive for an old carrier are rejected, and only matched pongs feed `rttSample` (tested). (5) Promotion and demotion follow §5. (6) Relay-only mode works without a peer host. (7) Record expiry (`sender.expired`) ends the session and fails unacked RPCs as ambiguous (tested). (8) Demotion only from `RemoteTransportPathMonitor.stalled` or a hard failure; one monitor per carrier, `reset` on every change; resume via `carrierFailed(…, monitor.ptoMs())` + `carrierChanged`; no timer re-sends (tested: a slow but draining carrier is never demoted or re-sent to). (9) Loss recovery: `receiver.repairDue(now, monitor)` on every tick, `sender.probeDue(now, monitor.ptoMs())` → probe ping, `receiver.sweep(now, monitor.idleTimeoutMs())` → ONE sealed `remoteTransportRepair(sequences)` per non-empty round → `sender.repair`; every ping carries `sent: sender.probeThrough(carrier, bufferedAmount)`, and an authenticated ping's `sent` goes to `receiver.probe`; `monitor.outstanding(bytes, now)` after every push and ack (tested: a dropped middle record and a dropped final record are both recovered). (10) Promotion gated by path validation (a fresh ping/pong) and `remoteTransportCarrierFits`; no hold-down. (11) One cached ICE/TURN credential set serves both peers of the session (live view and transport); TURN allocations are logged per session (count, relayed path, never credentials). (12) On the relay delivery path, every sealed transport message goes on the non-droppable relay path (`droppable: false`, never through the droppable `broadcastEncrypted` fan-out); dropping and coalescing happen only before sealing (tested: a busy relay leg never loses a sealed record). (13) Messages are split with `splitRemoteTransportPayload` (64 MiB cap, refused before sealing through the existing oversize refusal); the desktop uses the shared process pool (`new RemoteTransportMessageAssembler()`), holds a `wait` payload without pulling further records, and ends a `stalled` assembly's session with `close()`. The daemon ↔ app hop (§3 "Where the carrier runs"): the daemon's stand-in bridge implements `RemoteTransportPeerBridge` with `queued` = unacknowledged hop bytes + the app's last reported load, and `BUFFER_HIGH_BYTES` holds end to end across both hops (tested with the real `peer-window` and a fake Electron); no app, a detach, a restart or a silent app fails to the relay as `peer-host-unavailable`, and a later attach serves the next offer (tested); the app accepts commands only from this PC's daemon connection; with the rollout switch off there is no stand-in, no attach, no window and no traffic (tested). |
| 1B Hidden transport renderer | `src/preload/remote-transport-peer.ts`, `src/renderer/remote-transport-peer.html`, `src/renderer/remote-transport-peer-host/main.ts`, `electron.vite.config.ts`                                                                     | A dedicated hidden renderer, brokered by window main like `sender-window.ts`. It offers, applies the answer and candidates, checks fingerprints, exposes the channel with `bufferedAmountLowThreshold` and the high-water mark, and reports a crash as `peer-host-unavailable`. Plus:                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |

- It creates both channels (`mixdog-transport` and `mixdog-transport-control`, both reliable and ordered) and reports `pc.sctp.maxMessageSize` after connect.
- It sets `bufferedAmountLowThreshold` before the first send, and re-checks `bufferedAmount` right after registering the low listener (a drain that happened in between is not missed).
- Bytes queued on the main → hidden-renderer IPC hop count toward the high-water mark together with `bufferedAmount`.
- Fast-LAN throughput is measured and recorded (MB/s, CPU), and the bounds hold there.
- **Control under bulk saturation** (with 1C): with the app channel kept at the bulk gate by a media transfer, the control channel's ping round trip and ack latency are measured and recorded; they must stay within the base RTT plus the time to drain what the backpressure allows ahead of them (`BUFFER_HIGH_BYTES` across both channels and the IPC hop, at the measured throughput), and the path must never be judged `silent` or `no-progress` while bulk drains (tested). |
  | 1C Phone | `src/renderer/remote-transport-peer.ts`, `src/renderer/remote-transport-peer.test.mjs`, `src/renderer/remote-shim-state.ts` | The hello is built with `helloFields`. The phone verifies the transcript confirmation (`confirmHandshake` on `e2ee-ready`) before `finishOpen` and before sending anything on the session; a missing, stripped or altered confirmation sends nothing and ends the session (tested). The phone answers, sends through split → seal → sender, and receives through receiver → open → assembler. A pre-seal refusal leaves the next sequence unchanged. Suspension closes the peer. Gated off until rollout step 4. Plus:
- The same two channels (both ordered), the `maxMessageSize` gate, and the backpressure hardening as 1B: threshold set before the first send, and `bufferedAmount` re-checked after the low listener.
- **Mobile resume:**
  - ping at once (control channel and relay) on `visibilitychange` to visible, `pageshow`, `resume` and `online`;
  - after any hidden period, treat an `open` `readyState` as unproven until that ping is answered, because SCTP never aborts a dead path on its own;
  - rely on no timer during suspension: everything is re-proven on wake.
- Every sealed transport message goes to the relay as non-droppable; dropping and coalescing happen only before sealing (tested).
- Loss recovery as 1A (9): `repairDue(now, monitor)` → one repair box per round, `probeDue` → ping with `sent` from `probeThrough`, `probe(sent, now)` on an authenticated ping.
- `e2ee-ready` in a transport session is taken only as app record 1 from the receiver (`MXT` kind 1), never as a bare box (§1); otherwise the legacy form.
- The control-under-bulk-saturation test as 1B, from the phone side.
- Control lanes and RTT security as 1A (4): the same lane lifecycle (register on the received offer, activate on promotion, retire on close, nothing on ICE restart), seal-order handoff, `sealControl(value, lane)` / `openControl(raw, lane)`, and a pong is accepted only if it matches a locally timed, outstanding ping id sent on the CURRENT carrier, and each id is consumed once; unsolicited pongs, repeats and pongs that arrive for an old carrier are rejected, and only matched pongs feed `rttSample` (tested).
- The phone assembler is `new RemoteTransportMessageAssembler()` (the page's own pool), with the same `wait` and `stalled` handling as 1A. |
  | 1D Media adapter | `src/renderer/public/sw-media.js`, `src/renderer/remote-file-preview.ts`, `src/renderer/remote-file-preview.test.mjs` | Range, version, lease and device semantics are identical on both lanes. Backpressure counts **encoded and encrypted wire bytes** (box plus framing), not plaintext, and pauses readers above the high-water mark (tested). Cancel stops the pump. Media records are pushed with `{ stream: id }`: admitted only at or below the low-water mark, within the bulk share and the per-stream credit, so an RPC sent during a download is never queued behind it (tested). |
  | 1E Relay and push | `apps/relay/lib/relay-legs.mjs`, `apps/relay/lib/relay-legs.test.mjs`, `apps/relay/lib/relay-transport.mjs` | (1) A leg is foreground only with authenticated liveness within `FOREGROUND_STALE_MS`. (2) A deterministic fake-clock test of a frozen phone: still foreground at 34 999 ms, not foreground at 35 000 ms, while the leg stays registered; a `hidden` report removes eligibility at once. (3) Transport frames are never dropped as pushes. (4) In `relay-legs.mjs`, transport frames are forwarded with `forwardFrame` (and the binary path, `sendToPhone(phone, frame.data, frame.droppable)`) as non-droppable, and never go through `broadcastFrame`, which is droppable unless `critical`; a relay test proves that a full phone queue never silently drops a transport frame (it waits, defers or cuts the leg). (5) Transport frames of one leg are forwarded FIFO in both directions, never reordered (no `defer` path), so the relay is a FIFO control lane (tested). 1A calls the foreground tracking from session-wiring. |
  | 2 Integration | — | These pass end to end: relay-only; promote; demote mid-transfer (no loss, no replay error); forged relay frames (recovered within one PTO); a dropped middle record and a dropped final record recovered through repair; a carrier switch re-sends only above the resume point; revoke and suspend; media seek; a 27 MiB upload fragmented while acks and pings flow. |

**Order:** 0 → (1A ∥ 1B ∥ 1C ∥ 1D) → 1E → 2.

- 1A integrates 1B's bridge.
- 1D depends on 1A's stream routing.
- 1E's foreground tracking is called from 1A's session-wiring.

## 10. Constants and their sources

Sources: **(a)** a standard and the cited section (where the standard is adapted, §3 lists how); **(b)** an existing Mixdog
limit the relay path already enforces (`file:line`); **(c)** a measurement;
**derived** means computed only from (a)/(b) rows above it. Constant names
drop the `REMOTE_TRANSPORT_` prefix (`apps/desktop/src/shared/remote-transport.ts`).

| Constant                                                   | Value                                                                                                                              | Source                                                                                                                                                                                                                                                    | Use                                                                                                                      |
| ---------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `MAX_MESSAGE_BYTES`                                        | 65 466                                                                                                                             | (b) 64 KiB undeclared capacity `apps/relay/lib/relay-transport.mjs:44` − binary header 6 `relay-binary-frame.mjs:4` − longest routing id 64 `ids.mjs:4`, as `uplinkCeilings` computes (`relay-transport.mjs:180-182`); ≤ RFC 8841 §6.1 default 65 536 (a) | Largest carrier message                                                                                                  |
| `CHUNK_HEADER_BYTES` / `PREFIX_BYTES` / `BOX_HEADER_BYTES` | 25 / 5 / 24                                                                                                                        | Wire format (§3)                                                                                                                                                                                                                                          | Framing                                                                                                                  |
| `CHUNK_BYTES`                                              | 65 441                                                                                                                             | derived: message − chunk header                                                                                                                                                                                                                           | Chunking                                                                                                                 |
| `MAX_CONTROL_BOX_BYTES` / `_PLAINTEXT_BYTES`               | 65 461 / 65 421                                                                                                                    | derived: one message − prefix; − box header and tag                                                                                                                                                                                                       | Signaling, acks                                                                                                          |
| `MAX_ACK_RANGES`                                           | 1 815                                                                                                                              | derived: maximal ranges that fit one control box beside the largest ack envelope (RFC 9000 §19.3 sets no count)                                                                                                                                           | Ack ranges                                                                                                               |
| `MAX_RECORD_PLAINTEXT_BYTES` / `MAX_RECORD_BYTES`          | 1 MiB / 1 MiB + 40                                                                                                                 | (b) `MEDIA_WINDOW_MAX_BYTES` (= `RELAY_E2EE_TRANSPORT_MAX_PLAINTEXT_BYTES`, `shared/remote-e2ee.ts:392`)                                                                                                                                                  | Record cap                                                                                                               |
| `MAX_CHUNKS`                                               | 17                                                                                                                                 | derived                                                                                                                                                                                                                                                   | Chunk count bound                                                                                                        |
| `remoteTransportRecordCharge`                              | max(record bytes, 65 466)                                                                                                          | derived: one carrier message (`MAX_MESSAGE_BYTES`) per record; the window is in bytes only, as RFC 9000 flow control (§4)                                                                                                                                 | What every record costs against the window, at both ends                                                                 |
| `MAX_RECORDS_IN_FLIGHT`                                    | 128                                                                                                                                | derived: 8 MiB window (`relay-transport.mjs:198-199`) ÷ 65 466                                                                                                                                                                                            | Receiver reorder span; ack-range bound; `ping.sent` clamp                                                                |
| Control replay rule                                        | per authorized lane: accept only above the lane's high-water (reorder window 0); lane in the AAD; at most 3 lanes + an epoch floor | derived: see **Control boxes in flight** below (`shared/remote-e2ee.ts` `openControl`, `registerControlLane`)                                                                                                                                             | `sealControl(value, lane)`, `openControl(raw, lane)`                                                                     |
| `MAX_OUTSTANDING_BYTES` = `FUTURE_BUDGET_BYTES`            | 8 MiB                                                                                                                              | (b) `PHONE_QUEUE_LIMIT_BYTES` / `UPLINK_QUEUE_LIMIT_BYTES` `relay-transport.mjs:198-199`                                                                                                                                                                  | Sender window; receiver budget behind the head (both in charged bytes)                                                   |
| `CANDIDATES_PER_SLOT`                                      | 2                                                                                                                                  | Structural minimum (the genuine copy beside one forged one); not a tuning                                                                                                                                                                                 | Rival assemblies                                                                                                         |
| `OPEN_WORKING_BYTES`                                       | 2 × record + 5 × plaintext                                                                                                         | derived: allocation inventory of `decryptJson` (slice and copy, GCM output, inflate chunks and join, UTF-16 string)                                                                                                                                       | Head reserve                                                                                                             |
| `HEAD_RESERVE_BYTES`                                       | ≈ 9.0 MiB                                                                                                                          | derived: 2 × record + open working set                                                                                                                                                                                                                    | Head-of-line reserve                                                                                                     |
| `RECEIVE_BUDGET_BYTES`                                     | ≈ 17.0 MiB                                                                                                                         | derived: future budget + head reserve                                                                                                                                                                                                                     | Receiver record budget                                                                                                   |
| `BULK_OUTSTANDING_BYTES`                                   | 8 MiB − 1 MiB − 40                                                                                                                 | derived: window − one maximal record                                                                                                                                                                                                                      | Bulk share                                                                                                               |
| `MEDIA_STREAM_CREDIT_BYTES`                                | 1 MiB                                                                                                                              | (b) `MEDIA_PAUSE_BUFFER_BYTES` `apps/relay/lib/relay-media-proxy.mjs:20`                                                                                                                                                                                  | Per-stream credit                                                                                                        |
| `MEDIA_CHUNK_MAX_CHARS` / `MEDIA_RECORD_MAX_BYTES`         | 87 424 / 87 586                                                                                                                    | derived from (b) `MEDIA_SEGMENT_BYTES` `shared/remote-media-crypto.ts:27` and the exact chunk envelope                                                                                                                                                    | Bulk admission                                                                                                           |
| `MAX_MEDIA_STREAMS`                                        | 32                                                                                                                                 | (b) `MAX_MEDIA_STREAMS` `relay-media-proxy.mjs:24`                                                                                                                                                                                                        | Concurrent media streams                                                                                                 |
| `BUFFER_LOW_BYTES`                                         | 1 MiB                                                                                                                              | (b) `SKIP_PUSH_BUFFER_BYTES` `relay-transport.mjs:194` (where the relay sheds low-priority frames)                                                                                                                                                        | `bufferedAmountLowThreshold`; bulk gate                                                                                  |
| `BUFFER_HIGH_BYTES`                                        | 8 MiB                                                                                                                              | (b) per-leg queue `relay-transport.mjs:198-199`                                                                                                                                                                                                           | Stop writing; pause readers                                                                                              |
| `MAX_APPLICATION_MESSAGE_BYTES`                            | 64 MiB                                                                                                                             | (b) `MAX_FRAME_BYTES` `relay-transport.mjs:13`                                                                                                                                                                                                            | Message cap, both directions                                                                                             |
| `FRAGMENT_BYTES` / `MAX_FRAGMENTS`                         | 786 348 / 86                                                                                                                       | derived: largest multiple of 3 whose base64url plus the largest envelope fits one record                                                                                                                                                                  | Fragmentation                                                                                                            |
| `PART_BYTES` / `MAX_PARTS` / `LARGE_OUTSTANDING_BYTES`     | 262 144 / 256 / 4 MiB                                                                                                              | Mixdog choice: a part small enough that an overtaking message waits for at most one part's seal; half the window kept free for the messages that overtake                                                                                                 | Binary records (§3)                                                                                                      |
| `ASSEMBLY_POOL_BYTES`                                      | 72 MiB                                                                                                                             | (b) 64 MiB frame `relay-transport.mjs:13` + 8 MiB queue `:198-199`                                                                                                                                                                                        | Large-message assembly of the PC's replies; the PC takes none of a phone's (`AssemblyPool::for_phones`)                  |
| `ASSEMBLY_IDLE_MS` / `RECORD_EXPIRY_MS`                    | 60 s / 60 s                                                                                                                        | (b) `INGRESS_WAIT_TIMEOUT_MS` `relay-transport.mjs:249`                                                                                                                                                                                                   | Stalled large message; no ack progress ends the session                                                                  |
| `INITIAL_RTT_MS`                                           | 333 ms                                                                                                                             | (a) RFC 9002 §6.2.2 kInitialRtt                                                                                                                                                                                                                           | RTT before a sample                                                                                                      |
| `GRANULARITY_MS`                                           | 1 ms                                                                                                                               | (a) RFC 9002 §6.1.2 kGranularity                                                                                                                                                                                                                          | Loss delay, PTO                                                                                                          |
| `PACKET_THRESHOLD`                                         | 3                                                                                                                                  | (a) RFC 9002 §6.1.1 kPacketThreshold (value as in the RFC; counted on receiver evidence, §3)                                                                                                                                                              | Loss declaration                                                                                                         |
| `TIME_THRESHOLD_NUM` / `_DEN`                              | 9 / 8                                                                                                                              | (a) RFC 9002 §6.1.2 kTimeThreshold (value as in the RFC; timed from receiver evidence, §3)                                                                                                                                                                | Loss declaration                                                                                                         |
| PTO                                                        | `smoothed_rtt` + max(4·`rttvar`, 1 ms) + 25 ms; 1 024 ms initially; ×2 per expiry                                                  | (a) RFC 9002 §6.2.1 formula, adapted (§3: receiver-driven, reset on delivery commit)                                                                                                                                                                      | Repair re-requests, sender probe; also the post-switch hold, a Mixdog optimization                                       |
| `PTO_PROBES`                                               | 2                                                                                                                                  | (a) RFC 9002 §6.2.4 ("up to two"), applied to repair re-requests                                                                                                                                                                                          | Re-requests per PTO expiry                                                                                               |
| `MAX_ACK_DELAY_MS`                                         | 25 ms                                                                                                                              | (a) RFC 9000 §18.2 default `max_ack_delay`                                                                                                                                                                                                                | Delayed ack; PTO term                                                                                                    |
| `ACK_ELICITING_THRESHOLD`                                  | 2                                                                                                                                  | (a) RFC 9000 §13.2.2                                                                                                                                                                                                                                      | Ack after two records                                                                                                    |
| `MAX_IDLE_TIMEOUT_MS`                                      | 6 s                                                                                                                                | (b) `DESKTOP_HANDSHAKE_STALL_MS` 4 s `apps/relay/lib/relay-legs.mjs:58` + `DESKTOP_LIVENESS_PROBE_MS` 2 s `:61`; effective = max(6 s, 3 × PTO), (a) RFC 9000 §10.1                                                                                        | `silent`; incomplete-assembly eviction; the `no-progress` application-progress policy (a Mixdog policy, not an RFC rule) |
| `PING_MS`                                                  | 2 s                                                                                                                                | (b) `DESKTOP_LIVENESS_PROBE_MS` `relay-legs.mjs:61` (RFC 9000 §10.1.2 keep-alive sets no interval)                                                                                                                                                        | Keep-alive ping                                                                                                          |
| `FOREGROUND_STALE_MS`                                      | 35 s                                                                                                                               | (b) the phone's liveness probe: 25 s silence + 10 s pong wait                                                                                                                                                                                             | Push foreground eligibility                                                                                              |
| `NEGOTIATION_TIMEOUT_MS`                                   | 39.5 s                                                                                                                             | (a) RFC 5389 §7.2.1 (Rc = 7, RTO = 500 ms, Rm = 16); same value as `main/remote-webrtc/viewer.ts:38`                                                                                                                                                      | Offer to channel open                                                                                                    |
| Message measurement                                        | ≤ 96 KiB frames, ≤ 243 KB first transcript                                                                                         | (c) `daemon.log`, §4                                                                                                                                                                                                                                      | Parity evidence only (no constant depends on it)                                                                         |

**Removed in this round:** the repair wait "9/8 × RTT" with a "3 × RTT +
50 ms" backoff doubling to 6 s (now RFC 9002 §6.1/§6.2), the repair token
bucket and its per-round cap of 32 (now one declared repair per sequence plus
§6.2.4 probes), the promotion hold-down ladder 6 s → 300 s / 600 s reset (no
standard covers it), the 50 ms ack delay and 256 KiB ack-every (now RFC 9000
§13.2/§18.2), the 32 KiB chunk ("half" of a limit), the 16 MiB receive budget
(a renderer limit, not a relay one), the 256 KiB low-water mark and media
credit, the "half the window" bulk share, the stall bound "3 × ping", and
the 1 024-record window (now byte-only with a per-record charge), the
64-entry control replay window (now per-lane, see below) and the
3 × PTO "persistent congestion" demotion (now the 6 s application-progress
policy).

### Control boxes in flight (the replay-window derivation)

**What one side can seal**, per direction, counted against the 128-record
window and one PTO:

| Source        | Boxes                                                                                                                                                                                                                   |
| ------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Acks          | One per 2 delivered records, or one per record when the 25 ms timer fires first (it fires only with a record pending): at most 128 per 128-record window, plus one forced re-ack per duplicate burst or carrier change. |
| Repair rounds | One box per `repairDue` round with output: one declaration round per new piece of evidence, plus one round per PTO expiry (at most 2 sequences).                                                                        |
| Pings / pongs | One keep-alive per `PING_MS` (2 s) plus one probe per PTO expiry; one pong per peer ping.                                                                                                                               |
| Signaling     | Offer, answer, candidates and close of the current `generation` (relay lane only).                                                                                                                                      |

**Why a shared window has no fixed size.** Across lanes the count of boxes
that overtake one box is not bounded by any constant. Example: on a 1 ms LAN
direct path the 128-record window turns over every RTT, so acks alone run at
about 64 boxes per millisecond; a signaling box on the relay lane spends about
76 ms in transit (half the 152 ms Korea–LA round trip), so about 4 900 direct
acks are sealed after it and arrive before it. No sliding window of fixed
size (64, 1 024 or any other) keeps it, which is the failure the review found.

**Per lane, the bound is 0.** Each lane is FIFO end to end:

- the relay lane: one WebSocket (TCP) per leg, forwarded FIFO by the relay
  (1E done-when 5);
- a direct lane: the ordered `mixdog-transport-control` SCTP stream
  (RFC 9260 §6.6);
- the sender hands boxes to a lane in seal order (`sealControl` resolves in
  sequence order).

So within one lane no genuine box is ever overtaken, the reorder window is
**0**, and the replay rule is "above the lane's high-water mark". Across lanes
no order is assumed. A repair round is one box, so a full 128-sequence round
cannot push its own start out of any window.

**Why the lane is authenticated and the table bounded.** If the lane were only
a local label, anyone able to inject on one carrier (the relay can) could
replay a box under another lane name, and each new name would start at
high-water 0. So the lane (kind, epoch, connectionId) is in the AAD — a box
opens only on the lane it was sealed for — and only lanes authorized by
signaling exist: the relay, the current connection and one pending one. A
direct epoch must exceed every epoch ever registered, so a superseded
connection can never be registered again, and the retained state is three
high-water marks and one floor however many connections a session churns
through.
