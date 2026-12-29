//! One-time migration bookkeeping (FORMAT.md §10): manifest, framed journal, item state
//! machine, completion marker and quarantine reason. One shape for every kind, including
//! the Electron-profile kind group `desktopProfile` (SPEC §4.11).

use serde::Deserialize;
use serde::Serialize;

use super::bounded::Digest;
use super::bounded::ITEM_KEY_MAX;
use super::bounded::SHA256_HEX_MAX;
use super::bounded::Text;

/// A manifest item key; bounded so every journal entry fits one frame.
pub type ItemKey = Text<ITEM_KEY_MAX>;

pub const MANIFEST_FORMAT: u32 = 1;
pub const COMPLETE_FORMAT: u32 = 1;
pub const REASON_FORMAT: u32 = 1;
/// Paths relative to `<D>`.
pub const MANIFEST_PATH: &str = "migration/manifest.json";
/// The journal is one framed file, `migration/journal.000000`, ordinals from 0.
pub const JOURNAL_PATH: &str = "migration/journal.000000";
pub const STAGE_DIR: &str = "migration/stage";
/// Which blobs the logs of sessions wrote (`crate::written`). Every core before this file sweeps the tmp names of the migration's
/// folder at each start, before it serves, and this is one: it is there only while no such core had the folder.
pub const WRITTEN_BLOBS_PATH: &str = "migration/.blobs-written.tmp-0000000000000000";
pub const COMPLETE_PATH: &str = "migration/complete.json";
/// The generation marker of the profile files a completed migration moves later (`supplement` of the desktop profile group):
/// `{generation, profile, items:[{file, kind, target, sha256, size, secret, state}]}`. Absent = generation 1 (the first pass only).
pub const PROFILE_GEN_PATH: &str = "migration/profile-gen.json";
/// The manifest and journal of the late desktop-profile pass: a migration that completed with
/// no profile named, run again with one. `complete.json` names the manifest it completed
/// (this one once the pass is done), so the profile it records is the manifest's `roots.profile`.
pub const LATE_MANIFEST_PATH: &str = "migration/late-manifest.json";
pub const LATE_JOURNAL_PATH: &str = "migration/late-journal.000000";
/// `quarantine/<code>/<escaped key>/{reason.json, <moved files>}`.
pub const QUARANTINE_DIR: &str = "quarantine";
pub const REASON_FILE: &str = "reason.json";

/// `migration/manifest.json`, published before the journal's `plan` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub roots: Roots,
    /// Sorted by `key`.
    pub items: Vec<ManifestItem>,
    /// Files read by more than one item, sorted by `(root, path)`. A shared file is
    /// disposed when every consumer is `disposed`.
    pub shared: Vec<SharedSource>,
}

/// Absolute roots the relative source paths resolve against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roots {
    /// `<D>`.
    pub data: String,
    /// `<H>` = `~/.mixdog` (holds `projects.json`: preserved as it is; the core's first start imports it once into the `projects` rows).
    pub home: String,
    /// `<P>`, the Electron profile; absent when the data dir has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    Data,
    Home,
    Profile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFile {
    pub root: Root,
    /// Relative to the root, `/`-separated, no `.`/`..` segments.
    pub path: String,
    pub size: u64,
    /// 64 lowercase hex.
    pub sha256: String,
    /// Credential-bearing (class C): hashed here, never logged, moved with owner-only access.
    pub secret: bool,
}

/// A source file the plan names without its size and hash ([`ManifestItem::late_sources`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LateSource {
    pub root: Root,
    /// As [`SourceFile::path`].
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedSource {
    pub file: SourceFile,
    /// Item keys, sorted.
    pub consumers: Vec<String>,
}

/// One unit of planning, conversion, verification and disposal.
///
/// Keys: `session/<id>`, `store/<kind>`, `ledger`, `index`, `retire/<root>/<path>`,
/// `retain/<root>/<path>`, `desktopProfile/<kind>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestItem {
    pub key: ItemKey,
    pub group: KindGroup,
    pub kind: ItemKind,
    pub contract: Contract,
    /// Files this item alone owns, sorted by `(root, path)`. Empty for an item with `late_sources`.
    pub sources: Vec<SourceFile>,
    /// A `session` item's own files, sorted by `(root, path)`: named by the plan and not read by it. They are hashed
    /// when the item is converted and journaled as its `sources` ([`JournalRecord::Sources`]), which then stand for
    /// `sources` above.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late_sources: Vec<LateSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
}

/// Completion is reported per group (`complete.json.kinds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KindGroup {
    /// Everything under `<D>` and `<H>`.
    Data,
    /// The Electron profile `<P>` (SPEC §4.11).
    DesktopProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Contract {
    /// Becomes session-log records, SQLite rows or config keys.
    Convert,
    /// Bytes unchanged (in place, or moved to `target`).
    Preserve,
    /// Deleted at disposal.
    Retire,
    /// Moved to quarantine with an expected reason.
    Retain,
}

/// Every kind the planner can produce. The allowed contract per kind is in FORMAT.md §10.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemKind {
    // ── group `data`, converted ──
    /// 1.4.5 json, dev log, or the json+log pair, with archive, pending archive, turn
    /// checkpoints; consumes shared pending spools, worker indexes and profile metadata.
    Session,
    /// `usage/ledger.sqlite` converted in place to `user_version` 3.
    Ledger,
    /// `index/store.sqlite` built from every published session.
    Index,
    // ── group `data`, preserved ──
    AttachmentBlobs,
    Goals,
    QuotaResume,
    HumanGate,
    ConnectorAccounts,
    GatewaySessionRoutes,
    PromptCacheTouches,
    PromptCacheIdleGaps,
    Heartbeat,
    RoutineResults,
    Media,
    LedgerBackups,
    Settings,
    CoreMemory,
    ProjectsRegistry,
    Agents,
    Bots,
    Workflows,
    Schedules,
    Hooks,
    Skills,
    Plugins,
    McpConfig,
    ProjectConnectors,
    TuiPromptHistory,
    Worktrees,
    // ── group `data`, retired or retained ──
    /// Turn checkpoints whose session has no session item.
    OrphanCheckpoint,
    /// A reaped agent child's archived result none of whose parents migrates: no sources, retired (counted).
    OrphanArchivedAgent,
    /// `usage-rollup.local.json` and the `.migrated.bak` files (the live `gateway-usage.local.json[l]` stay): retired when the ledger's
    /// `metadata.importedThrough` exists, else retained `ledger_import_incomplete`.
    LedgerLegacyInputs,
    // ── group `desktopProfile` (SPEC §4.11), converted ──
    /// `desktop-session-metadata.json`: per-session `meta` records; entries naming no
    /// migrated session retire, counted.
    SessionMetadata,
    /// `desktop-projects.json` → `state/core.sqlite` `projects`.
    DesktopProjects,
    /// `agent-rooms.json` → `state/core.sqlite` `rooms`.
    AgentRooms,
    /// `agent-greetings.json` → config `agents.greeted`.
    AgentGreetings,
    /// `notification-preferences.json` → config `notifications`.
    NotificationPreferences,
    /// `session-auto-retention.json` → config `desktop.retentionState`.
    RetentionState,
    /// `remote-activated.json` → config `remote.activatedAt`.
    RemoteActivated,
    // ── group `desktopProfile`, preserved (moved) ──
    RemoteAccessSettings,
    RemoteClients,
    RelayDevice,
    RelayDeviceRevocations,
    RelayE2ee,
    PairingToken,
    NativePush,
    PcAccessRevokes,
    SelectedFileGrants,
    EditorBackups,
    EditorRecovery,
    /// `User/settings.json` (the user-level editor settings, JSONC) → `<D>/userdata/User/settings.json`, where the core reads it.
    UserEditorSettings,
    // ── group `desktopProfile`, moved by generation 2 (`migration/profile-gen.json`) ──
    /// `ssh-hosts.json` (+ `.bak`) → `<D>/desktop/ssh-hosts.json`.
    SshHosts,
    /// `port-forwards.json` (+ `.bak`) → `<D>/desktop/port-forwards.json`.
    PortForwards,
    /// `remote-hosts.json` (+ `.bak`) → `<D>/desktop/remote-hosts.json` (paired-PC credentials: owner-only).
    RemoteHosts,
    /// `server-windows.json` (+ `.bak`) → `<D>/desktop/server-windows.json`: the core restores the windows from it.
    ServerWindows,
    /// `new-task-receipts/` (one receipt per client submission id): the tree moves to `<D>/userdata/new-task-receipts/` at the same names, so a
    /// request retried after the upgrade is answered by the receipt Node wrote (a file that is no receipt binds nothing and is retired).
    NewTaskReceipts,
    /// `workspace/unclassified/` stays in place; its path becomes config
    /// `desktop.unclassifiedWorkspaceRoot`.
    UnclassifiedWorkspace,
    /// `remote-push.json`: retired (U-DS2), or its relay-path subset preserved.
    WebPush,
    // ── both groups ──
    /// Derived, cache, tmp, backup and bookkeeping files (one item per path).
    Retired,
    /// Files 1.4.5/dev already set aside (`carried_set_aside`, one item per path).
    SetAside,
}

/// Where a converted or moved item lands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Target {
    /// `<D>/sessions/<id>/`.
    Session { id: String },
    /// Records inside many session logs (shared converts).
    Sessions,
    /// A file or directory (preserve-move destination; equals the source for in place).
    File { root: Root, path: String },
    /// A table of `state/core.sqlite`.
    StateTable { table: StateTable },
    /// A key path of `<D>/mixdog-config.json`.
    ConfigKey { key: String },
    /// `<D>/usage/ledger.sqlite`, in place.
    Ledger,
    /// `<D>/index/store.sqlite`.
    Index,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateTable {
    Projects,
    Rooms,
}

/// Per-item states. `staged`/`published` are no-ops journaled for uniformity on preserve
/// items; retire items go `planned → verified → disposed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Planned,
    Staged,
    Published,
    Verified,
    Quarantined,
    /// A session the product's retention deletes: settled without being converted, its sources removed at disposal.
    Expired,
    Disposed,
}

impl ItemState {
    /// The item state machine (FORMAT.md §10.5); every other pair is a journal violation.
    pub const fn can_advance(self, to: ItemState) -> bool {
        use ItemState::*;
        matches!(
            (self, to),
            (Planned, Staged)
                | (Planned, Verified)
                | (Planned, Quarantined)
                | (Planned, Expired)
                | (Expired, Disposed)
                | (Staged, Published)
                | (Staged, Quarantined)
                | (Published, Verified)
                | (Published, Quarantined)
                | (Verified, Disposed)
                | (Quarantined, Disposed)
        )
    }
}

/// Journal frame payloads (`k` first, as session records).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum JournalRecord {
    /// Ordinal 0: every manifest item enters `planned`.
    Plan(PlanEntry),
    /// The size and hash of an item's `late_sources` as they are when the item is converted: once per item, while it
    /// is `planned`, before anything of it is staged.
    Sources(SourcesEntry),
    Staged(StagedEntry),
    Published(KeyEntry),
    Verified(VerifiedEntry),
    Quarantined(QuarantinedEntry),
    /// The product's retention deletes this session: it is not converted. Journaled with the time it was judged at, before
    /// the `judged` phase that closes the judgement.
    Expired(ExpiredEntry),
    Disposed(KeyEntry),
    Phase(PhaseEntry),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpiredEntry {
    pub key: ItemKey,
    /// Epoch milliseconds.
    pub judged_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanEntry {
    pub manifest_sha256: Text<SHA256_HEX_MAX>,
    pub items: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcesEntry {
    pub key: ItemKey,
    /// Sorted by `(root, path)`; what the item is converted from, verified against and disposed by.
    pub sources: Vec<SourceFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagedEntry {
    pub key: ItemKey,
    /// SHA-256 of the staged output (the `log.*` files in order for a session).
    pub output_sha256: Text<SHA256_HEX_MAX>,
    /// Lone UTF-16 surrogates in the source text replaced by U+FFFD (FORMAT.md §10.9);
    /// 0 for preserve and retire items.
    pub replaced_surrogates: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyEntry {
    pub key: ItemKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedEntry {
    pub key: ItemKey,
    /// `sha256:` digest of the verified observable state; absent for retire items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantinedEntry {
    pub key: ItemKey,
    pub code: QuarantineCode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhaseEntry {
    pub phase: Phase,
    /// `judged` only: the time the judgement was made at, epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Every item is `verified` or `quarantined`; disposal may start.
    VerifiedAll,
    /// The product's retention has judged the sessions still planned, at `at`: every session it deletes is journaled
    /// `expired` before this frame, and none is after it. Written whatever the verdicts, before any session converts.
    Judged,
}

/// `migration/complete.json`; the runtime checks only this file before `Serving`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Complete {
    pub format: u32,
    pub manifest_sha256: String,
    pub journal_end_ordinal: u64,
    pub kinds: CompleteKinds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteKinds {
    pub data: Counts,
    #[serde(rename = "desktopProfile")]
    pub desktop_profile: Counts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub verified: u64,
    pub quarantined_expected: u64,
    pub quarantined_unexpected: u64,
    pub retired: u64,
    pub retained: u64,
    pub dangling: u64,
    /// Sessions the product's retention deletes, removed without being converted.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expired: u64,
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if takes a reference")]
fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// `quarantine/<code>/<escaped key>/reason.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantineReason {
    pub format: u32,
    pub key: String,
    pub code: QuarantineCode,
    /// Equals `code.expected()`; written so an exported folder explains itself.
    pub expected: bool,
    pub detail: String,
    pub sources: Vec<QuarantinedSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantinedSource {
    pub root: Root,
    /// Original path; the file sits in the quarantine folder under its base name.
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuarantineCode {
    CarriedSetAside,
    LedgerImportIncomplete,
    ParseError,
    SchemaViolation,
    IdMismatch,
    ItemTooLarge,
    ArchiveParseError,
    DigestMismatch,
    /// Runtime repair of a damaged session log (FORMAT.md §3.4), not a migration code.
    SessionDamage,
}

impl QuarantineCode {
    /// Expected quarantines do not fail the release gate.
    pub const fn expected(self) -> bool {
        matches!(self, QuarantineCode::CarriedSetAside | QuarantineCode::LedgerImportIncomplete)
    }
}
