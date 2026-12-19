-- index/store.sqlite, user_version 22: catalog + history projection + submission receipts.
-- Bump user_version with every change to this file. 18 is the first released version, and every step from it ships
-- with its own in-place step (18 to 19: `sqlite.rs` `upgrade_from_18`; 19 to 20: `upgrade_from_19`, the
-- `history_turn` index; 20 to 21: `upgrade_from_20`, the turn end form and
-- `compactions_cid`; 21 to 22: `upgrade_from_21`, the guarded `session_search_update`) unless it changes what the logs are projected
-- into: a rebuild reads every log, and on a long-used data directory it took minutes. A rebuild stays for an index no
-- step reaches (a dev build's, a damaged one, a change whose rows must be derived again).
-- Derived and rebuildable from sessions/*/log.* (FORMAT.md §8). Holds no user data.
-- Connection settings (not stored here): journal_mode=WAL, synchronous=FULL,
-- wal_autocheckpoint=0, busy_timeout=0, foreign_keys=OFF.

PRAGMA application_id = 1297631576; -- 0x4D584958 'MXIX'
PRAGMA auto_vacuum = INCREMENTAL;
PRAGMA user_version = 22;

-- Key/value: GC state (`gc:*`), maintenance job cursors (`job:<id>`).
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;

-- One row per session: projection state (Codex thread_history_projection_state folded
-- in), the dirty mark of RL §9.2, list/sort/filter columns and the list row itself.
-- `sid` is the stable integer key of the title search index; rows are written with
-- INSERT … ON CONFLICT(id) DO UPDATE, never OR REPLACE (which would skip the
-- search triggers).
CREATE TABLE sessions (
    sid INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    dirty INTEGER NOT NULL CHECK (dirty IN (0,1)),
    status TEXT NOT NULL CHECK (status IN ('ok','damaged','indeterminate')),
    damage TEXT,
    deleted INTEGER NOT NULL CHECK (deleted IN (0,1)),
    base_session TEXT,
    log_id TEXT NOT NULL,
    newest_file_no INTEGER NOT NULL,
    projected_file_no INTEGER NOT NULL,
    projected_offset INTEGER NOT NULL,
    projected_ordinal INTEGER NOT NULL,
    history_rev INTEGER NOT NULL,
    row_count INTEGER NOT NULL,
    visible_count INTEGER NOT NULL,
    activity REAL NOT NULL,
    created_at REAL,
    updated_at REAL,
    closed INTEGER NOT NULL CHECK (closed IN (0,1)),
    archived_at REAL,
    cwd TEXT,
    visibility TEXT,
    owner_session_id TEXT,
    parent_session_id TEXT,
    agent TEXT,
    source_type TEXT,
    -- Session search (FORMAT.md §8.2, the desktop session-search.ts contract):
    -- 'task' | 'project' | other; only task/project rows are searched.
    classification TEXT,
    archived INTEGER NOT NULL CHECK (archived IN (0,1)),
    -- The `[Image]`/`[Video]`/`[File]` placeholder kind when the display title is a
    -- localized label; refolded when the UI language changes.
    title_kind TEXT CHECK (title_kind IN ('image','video','file')),
    -- localeCompare order of `id` as bytes (FORMAT.md §8.2).
    id_key BLOB NOT NULL,
    -- The header's raw `title` (1.4.5 `readStoredSessionMetadata`: `session.title || null`);
    -- NULL when absent or empty. The list row's `title` is the cleaned one.
    title TEXT,
    -- fold(x) = Unicode default lowercase of x (no normalization); NULL for absent fields.
    title_fold TEXT NOT NULL,
    preview_fold TEXT,
    cwd_fold TEXT,
    project_fold TEXT,
    id_fold TEXT NOT NULL,
    model_fold TEXT,
    source_fold TEXT,
    summary TEXT NOT NULL,
    -- The worker index (FORMAT.md §8.2): the header's `worker` map as JSON and its keys
    -- (worker.rs `WorkerKeys`); all NULL without a map or for a Lead pool row.
    -- `worker_tag` is '' for a map without a tag.
    worker TEXT,
    worker_tag TEXT,
    worker_owner TEXT,
    worker_host_pid INTEGER,
    -- The session's own `agentTag` and parent link (worker.rs `TagKeys`): the newest
    -- session per tag. NULL unless an agent registry session with a tag, not Lead pool.
    agent_tag TEXT,
    agent_owner TEXT,
    -- The name the user gave the session: the header's `title` when its `titleSource` is `user`
    -- (`updateSessionManualTitle`); NULL otherwise. Node kept it as `names[id]` of the desktop's session metadata.
    user_name TEXT,
    -- The header members a listing of sessions reads (worker.rs `LISTED_FIELDS`) as a JSON object, so a listing reads
    -- this row and opens no log. NULL for a session kept only to host a worker row.
    listed TEXT,
    -- The worker index revision (`worker_revision`) of this row's last change the agent registry loads; 0: none.
    worker_rev INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX sessions_recent ON sessions(deleted, activity DESC, id);
CREATE INDEX sessions_created ON sessions(deleted, created_at DESC, id);
CREATE INDEX sessions_visibility_recent ON sessions(visibility, activity DESC, id);
CREATE INDEX sessions_cwd_recent ON sessions(cwd, activity DESC, id);
CREATE INDEX sessions_owner ON sessions(owner_session_id) WHERE owner_session_id IS NOT NULL;
CREATE INDEX sessions_parent ON sessions(parent_session_id) WHERE parent_session_id IS NOT NULL;
CREATE INDEX sessions_dirty ON sessions(id) WHERE dirty = 1;
-- The search result order (archived last, newest activity, localeCompare id), over the
-- searchable rows only: serves the empty query and short needles.
CREATE INDEX sessions_search_order ON sessions(deleted, archived, activity DESC, id_key)
    WHERE classification IN ('task','project');
CREATE INDEX sessions_title_kind ON sessions(title_kind) WHERE title_kind IS NOT NULL;
-- Worker rows by tag and owner, by owner, by host pid, and all of them; newest first.
CREATE INDEX sessions_worker_tag ON sessions(worker_tag, worker_owner, created_at DESC, id)
    WHERE worker_tag IS NOT NULL;
CREATE INDEX sessions_worker_owner ON sessions(worker_owner, created_at DESC, id)
    WHERE worker_owner IS NOT NULL;
CREATE INDEX sessions_worker_pid ON sessions(worker_host_pid, created_at DESC, id)
    WHERE worker_host_pid IS NOT NULL;
CREATE INDEX sessions_workers ON sessions(created_at DESC, id) WHERE worker_tag IS NOT NULL;
CREATE INDEX sessions_agent_tag ON sessions(agent_tag, agent_owner, created_at DESC, updated_at DESC, id)
    WHERE agent_tag IS NOT NULL;

-- The worker index revision (FORMAT.md §8.2): what the agent registry loads (the worker
-- maps, the agent-only sessions' list rows, and whether each is listed) is followed by a
-- counter the triggers below bump inside every transaction that changes it, whichever
-- connection or process writes. A rolled-back write leaves the counter as it was. Each
-- changed row takes the new value in `sessions.worker_rev`; a row deleted (purged, marked or not:
-- a mark advances its revision, the purge after it is a removal of its own) leaves its id in `worker_removed`. A reader that reads the counter and
-- the rows past the revision it holds in one read transaction has every change since.
-- `gen` names the index built (a rebuild starts the counter at 0 again, so a revision means
-- something only with its generation). The DDL leaves it 0, so the migration's output is the same bytes however
-- often it is interrupted; the runtime, which opens or rebuilds an index while readers of the one before may live
-- (this process's registry across a reopen, another process's), sets a fresh odd value (`sqlite.rs` `NEW_GENERATION`). Removals are kept for the last 4096 revisions only:
-- `floor` is the newest revision whose removals were dropped, and a reader holding a revision
-- below it, or of another generation, is handed the whole index.
CREATE TABLE worker_revision (
    one INTEGER PRIMARY KEY CHECK (one = 1), rev INTEGER NOT NULL, floor INTEGER NOT NULL, gen INTEGER NOT NULL
);
INSERT INTO worker_revision (one, rev, floor, gen) VALUES (1, 0, 0, 0);
CREATE TABLE worker_removed (id TEXT PRIMARY KEY, rev INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX worker_removed_rev ON worker_removed(rev);
CREATE INDEX sessions_worker_rev ON sessions(worker_rev);
CREATE TRIGGER worker_rev_insert AFTER INSERT ON sessions
    WHEN NEW.worker IS NOT NULL OR NEW.visibility IS 'agent-only'
BEGIN
    UPDATE worker_revision SET rev = rev + 1;
    UPDATE sessions SET worker_rev = (SELECT rev FROM worker_revision) WHERE sid = NEW.sid;
END;
CREATE TRIGGER worker_rev_update
    AFTER UPDATE OF worker, deleted, log_id, created_at, activity, visibility, summary ON sessions
    WHEN ((NEW.worker IS NOT NULL OR OLD.worker IS NOT NULL)
          AND (NEW.worker IS NOT OLD.worker OR NEW.deleted IS NOT OLD.deleted OR NEW.log_id IS NOT OLD.log_id
               OR NEW.created_at IS NOT OLD.created_at))
      OR ((NEW.visibility IS 'agent-only' OR OLD.visibility IS 'agent-only')
          AND (NEW.visibility IS NOT OLD.visibility OR NEW.summary IS NOT OLD.summary OR NEW.activity IS NOT OLD.activity
               OR NEW.deleted IS NOT OLD.deleted OR NEW.log_id IS NOT OLD.log_id))
BEGIN
    UPDATE worker_revision SET rev = rev + 1;
    UPDATE sessions SET worker_rev = (SELECT rev FROM worker_revision) WHERE sid = NEW.sid;
END;
CREATE TRIGGER worker_rev_delete AFTER DELETE ON sessions
    WHEN OLD.worker IS NOT NULL OR OLD.visibility IS 'agent-only'
BEGIN
    UPDATE worker_revision SET rev = rev + 1;
    INSERT OR REPLACE INTO worker_removed (id, rev) VALUES (OLD.id, (SELECT rev FROM worker_revision));
    UPDATE worker_revision SET floor = max(floor, rev - 4096);
    DELETE FROM worker_removed WHERE rev <= (SELECT floor FROM worker_revision);
END;

-- Session search: a needle is a substring of one of the seven folded fields. A trigram
-- index over them (the writer folds, so the tokenizer stays case-sensitive and a phrase
-- match is exactly a substring test within one field). Maintained by triggers inside
-- the catalog writer's transactions.
CREATE VIRTUAL TABLE session_search USING fts5(
    title_fold, preview_fold, cwd_fold, project_fold, id_fold, model_fold, source_fold,
    content='sessions', content_rowid='sid', tokenize='trigram case_sensitive 1'
);
CREATE TRIGGER session_search_insert AFTER INSERT ON sessions BEGIN
    INSERT INTO session_search(rowid, title_fold, preview_fold, cwd_fold, project_fold, id_fold, model_fold, source_fold)
        VALUES (NEW.sid, NEW.title_fold, NEW.preview_fold, NEW.cwd_fold, NEW.project_fold, NEW.id_fold,
                NEW.model_fold, NEW.source_fold);
END;
CREATE TRIGGER session_search_delete AFTER DELETE ON sessions BEGIN
    INSERT INTO session_search(session_search, rowid, title_fold, preview_fold, cwd_fold, project_fold, id_fold,
            model_fold, source_fold)
        VALUES ('delete', OLD.sid, OLD.title_fold, OLD.preview_fold, OLD.cwd_fold, OLD.project_fold, OLD.id_fold,
                OLD.model_fold, OLD.source_fold);
END;
-- Guarded: the catalog upsert sets every fold column on each activity or status write, and rewriting unchanged
-- postings would write new FTS segments each time. `sqlite.rs` `SESSION_SEARCH_UPDATE_TRIGGER` is the same trigger.
CREATE TRIGGER session_search_update
    AFTER UPDATE OF title_fold, preview_fold, cwd_fold, project_fold, id_fold, model_fold, source_fold ON sessions
    WHEN NEW.title_fold IS NOT OLD.title_fold OR NEW.preview_fold IS NOT OLD.preview_fold OR NEW.cwd_fold IS NOT OLD.cwd_fold
      OR NEW.project_fold IS NOT OLD.project_fold OR NEW.id_fold IS NOT OLD.id_fold OR NEW.model_fold IS NOT OLD.model_fold
      OR NEW.source_fold IS NOT OLD.source_fold
BEGIN
    INSERT INTO session_search(session_search, rowid, title_fold, preview_fold, cwd_fold, project_fold, id_fold,
            model_fold, source_fold)
        VALUES ('delete', OLD.sid, OLD.title_fold, OLD.preview_fold, OLD.cwd_fold, OLD.project_fold, OLD.id_fold,
                OLD.model_fold, OLD.source_fold);
    INSERT INTO session_search(rowid, title_fold, preview_fold, cwd_fold, project_fold, id_fold, model_fold, source_fold)
        VALUES (NEW.sid, NEW.title_fold, NEW.preview_fold, NEW.cwd_fold, NEW.project_fold, NEW.id_fold,
                NEW.model_fold, NEW.source_fold);
END;

-- One row per `item` frame. (file_no, frame_offset, frame_len) locate the item frame;
-- amend_ordinal names the live `amend` whose body replaces it.
CREATE TABLE history (
    session TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    iid TEXT NOT NULL,
    turn TEXT,
    form INTEGER NOT NULL CHECK (form IN (0,1)),
    model INTEGER NOT NULL CHECK (model IN (0,1)),
    visible INTEGER NOT NULL CHECK (visible IN (0,1)),
    file_no INTEGER NOT NULL,
    frame_offset INTEGER NOT NULL,
    frame_len INTEGER NOT NULL,
    amend_ordinal INTEGER,
    superseded_rev INTEGER,
    -- JSON `{role, text, calls[]}` of a model message row: the parts a compaction can take
    -- out of it (the text row by `iid`, tool cards by call id). NULL for other rows.
    facets TEXT,
    -- `turns.end_form` of the row's turn: a row written after the turn's `started` frame takes it as it is written,
    -- and the input row written before that frame takes it from the frame, so a page reads it with the row.
    end_form INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session, ordinal)
) WITHOUT ROWID;
CREATE INDEX history_iid ON history(session, iid);
CREATE INDEX history_page ON history(session, ordinal) WHERE visible = 1 AND superseded_rev IS NULL;
CREATE INDEX history_model ON history(session, ordinal) WHERE model = 1 AND superseded_rev IS NULL;
-- The model messages of one turn, wherever in the log they lie: a page that shows a turn's end without all of its
-- messages asks for them by the turn (`sqlite.rs` `turn_messages_on`). The same index as `HISTORY_TURN_INDEX` there.
CREATE INDEX history_turn ON history(session, turn, ordinal) WHERE model = 1;

-- The ids besides `iid` by which a client names a row of the item at `ordinal`: a user row's submission id, a display row's
-- own id. A cursor names a row by such an id, so finding it is a lookup, not a scan of the history. Whether the row is live
-- is `history`'s.
CREATE TABLE history_alias (
    session TEXT NOT NULL,
    alias TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    PRIMARY KEY (session, alias, ordinal)
) WITHOUT ROWID;

-- One row per `model_switch` frame: a display-only boundary on the anchor (anchor_ordinal,
-- anchor_iid) — an `item` row, or a replacement entry of the `compacted` frame at
-- anchor_ordinal (found through `message_rows`) — shown while the anchor is live in the
-- reader's view. No superseded_rev: a rewind that keeps the anchor keeps its boundaries.
CREATE TABLE model_switches (
    session TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    anchor_ordinal INTEGER NOT NULL,
    anchor_iid TEXT NOT NULL,
    provider TEXT NOT NULL,
    model_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (session, ordinal)
) WITHOUT ROWID;
CREATE INDEX model_switches_anchor ON model_switches(session, anchor_ordinal, ordinal);

-- One row per `amend` frame.
CREATE TABLE amends (
    session TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    target_ordinal INTEGER NOT NULL,
    file_no INTEGER NOT NULL,
    frame_offset INTEGER NOT NULL,
    frame_len INTEGER NOT NULL,
    superseded_rev INTEGER,
    PRIMARY KEY (session, ordinal)
) WITHOUT ROWID;
CREATE INDEX amends_target ON amends(session, target_ordinal, ordinal);

-- One row per `compacted` frame. The checkpoint holds only the newest live one; a rewind
-- past it finds the next model-context start here.
CREATE TABLE compactions (
    session TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    cid TEXT NOT NULL,
    file_no INTEGER NOT NULL,
    frame_offset INTEGER NOT NULL,
    frame_len INTEGER NOT NULL,
    -- Where the display divider sits: the ordinal of the oldest live model message row
    -- the replacement kept, else the compaction's own ordinal. The divider precedes the
    -- first displayed row at or above it.
    boundary INTEGER NOT NULL,
    -- The divider's `at` (the record's optional `at`).
    at INTEGER,
    -- How the event decides what left the context (compaction_view::DropMode): 0 every row
    -- before `boundary` (a source that reports nothing), 1 none (a pass that took out
    -- nothing visible), 2 by the ids of `compaction_dropped`.
    drop_mode INTEGER NOT NULL CHECK (drop_mode IN (0,1,2)),
    -- 1: the record's `silent`: the context restarts, no divider is listed for it.
    silent INTEGER NOT NULL DEFAULT 0 CHECK (silent IN (0,1)),
    superseded_rev INTEGER,
    PRIMARY KEY (session, ordinal)
) WITHOUT ROWID;
CREATE INDEX compactions_live ON compactions(session, ordinal) WHERE superseded_rev IS NULL;
-- A divider's position names its compaction by `cid`: finding it is a lookup, not a walk of the session's compactions.
CREATE INDEX compactions_cid ON compactions(session, cid);

-- The ids of a `drop_mode` 2 compaction (kind 0 message id, 1 call id). Live exactly while
-- its `compactions` row is, so a rewind needs no write here. Keyed by id so the
-- compactions that took a given message or call out are one range.
CREATE TABLE compaction_dropped (
    session TEXT NOT NULL,
    kind INTEGER NOT NULL CHECK (kind IN (0,1)),
    id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    PRIMARY KEY (session, kind, id, ordinal)
) WITHOUT ROWID;

-- The catalog's message state (FORMAT.md §8.2). Rows are immutable versions keyed by log
-- position: a message of the model context (a model `message` item, or one entry of a
-- `compacted` replacement, which takes the compaction's ordinal and `idx` = its position)
-- has a first version at `ver` = the frame's ordinal, and one more version per `amend`
-- (`ver` = the amend's ordinal). `live` marks the current version of a live row;
-- `superseded_rev` is the ordinal of the rewind that removed the version, so a rewind past
-- an amend brings the earlier version back. `place` is the row's 1-based place among the
-- counted rows of its epoch, fixed when it was written. `file_no, frame_offset, frame_len`
-- locate the frame at `ver` that holds the version's body (the item, the `compacted`
-- frame's entry `idx`, or the amend): the model-context read (FORMAT.md §6.4).
CREATE TABLE message_rows (
    session TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    idx INTEGER NOT NULL,
    ver INTEGER NOT NULL,
    file_no INTEGER NOT NULL,
    frame_offset INTEGER NOT NULL,
    frame_len INTEGER NOT NULL,
    iid TEXT NOT NULL,
    counted INTEGER NOT NULL,
    real INTEGER NOT NULL,
    incoming INTEGER NOT NULL,
    place INTEGER NOT NULL,
    preview TEXT NOT NULL,
    line TEXT NOT NULL,
    routine TEXT NOT NULL,
    live INTEGER NOT NULL,
    superseded_rev INTEGER,
    PRIMARY KEY (session, ordinal, idx, ver)
) WITHOUT ROWID;
CREATE INDEX message_rows_iid ON message_rows(session, iid, ordinal);
CREATE INDEX message_rows_ver ON message_rows(session, ver) WHERE superseded_rev IS NULL;
CREATE INDEX message_rows_live ON message_rows(session, ordinal, idx) WHERE live = 1;
CREATE INDEX message_rows_preview ON message_rows(session, ordinal, idx) WHERE live = 1 AND preview <> '';
CREATE INDEX message_rows_line ON message_rows(session, ordinal, idx) WHERE live = 1 AND line <> '';
CREATE INDEX message_rows_incoming ON message_rows(session, ordinal, idx) WHERE live = 1 AND incoming = 1;

-- Aggregates of one context epoch: the root (`start` 0) or a live `compacted` frame
-- (`start` = its ordinal). Adjusted by deltas on append, amend and rewind; the live epoch
-- is the newest not superseded. Counts include this session's own rows only.
CREATE TABLE message_epochs (
    session TEXT NOT NULL,
    start INTEGER NOT NULL,
    count INTEGER NOT NULL,
    real INTEGER NOT NULL,
    superseded_rev INTEGER,
    PRIMARY KEY (session, start)
) WITHOUT ROWID;

-- What a fork inherits: its base's frames live at log position `position` (the fork
-- point, immutable) with ordinal below `cut` (the fork point, or lower after a rewind of
-- the child into the base range), snapshotted once. Immutable once `ready`; a later
-- rewind or amend of the base never reaches it. Versioned by log position like rows:
-- `valid_from` is the frame that set it (the session frame, or the child's rewind into the
-- base range, which adds a view with a lower cut); the view in force at a position is the
-- newest with a lower `valid_from`, and rewinds never remove one. A view is `pending`
-- until the base has projected up to `position` and the maintenance steps have run: the
-- hop (`hop_*`: session, time, cut) descends through the views of the bases while the cut
-- is below theirs (`scanning` = 0), then the rows of the final hop are paged by keyset
-- (`cur_ordinal`, `cur_idx`) into the accumulators.
CREATE TABLE message_views (
    session TEXT NOT NULL,
    valid_from INTEGER NOT NULL,
    base TEXT NOT NULL,
    position INTEGER NOT NULL,
    cut INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('ready','pending')),
    count INTEGER NOT NULL,
    real INTEGER NOT NULL,
    preview TEXT NOT NULL,
    line TEXT NOT NULL,
    routine TEXT NOT NULL,
    incoming TEXT NOT NULL,
    hop_session TEXT NOT NULL,
    hop_time INTEGER NOT NULL,
    hop_cut INTEGER NOT NULL,
    scanning INTEGER NOT NULL,
    cur_ordinal INTEGER NOT NULL,
    cur_idx INTEGER NOT NULL,
    PRIMARY KEY (session, valid_from)
) WITHOUT ROWID;
CREATE INDEX message_views_pending ON message_views(state) WHERE state = 'pending';

-- One row per run (`run` frames).
CREATE TABLE turns (
    session TEXT NOT NULL,
    rid TEXT NOT NULL,
    started_ordinal INTEGER NOT NULL,
    end_ordinal INTEGER,
    phase TEXT NOT NULL CHECK (phase IN ('started','completed','failed','interrupted')),
    superseded_rev INTEGER,
    -- The `started` record's `end`: 0 the turn's end is on the message it ended on, 1 it is a display item of its own.
    end_form INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session, rid)
) WITHOUT ROWID;
CREATE INDEX turns_order ON turns(session, started_ordinal);

-- Pending approvals of every session (the one cross-session enumerator).
CREATE TABLE approvals (
    session TEXT NOT NULL,
    aid TEXT NOT NULL,
    rid TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    file_no INTEGER NOT NULL,
    frame_offset INTEGER NOT NULL,
    frame_len INTEGER NOT NULL,
    PRIMARY KEY (session, aid)
) WITHOUT ROWID;

-- The reaped agent children whose archived result a session's header carries
-- (`archivedAgentResults`, archived_agent.rs): one row per (parent `session`, `child`), so a
-- child's parents are one index range and its read never scans other sessions.
CREATE TABLE archived_agents (
    session TEXT NOT NULL,
    child TEXT NOT NULL,
    PRIMARY KEY (session, child)
) WITHOUT ROWID;
CREATE INDEX archived_agents_child ON archived_agents(child);

-- Fork lineage: a base with children keeps its files.
CREATE TABLE fork_edges (
    base TEXT NOT NULL,
    child TEXT NOT NULL,
    PRIMARY KEY (base, child)
) WITHOUT ROWID;
CREATE INDEX fork_edges_child ON fork_edges(child);

-- Reference sets (offload_sources.rs): one row per source segment (`segment_key`) a session
-- may name the sidecars of: its header's `offloadSources`, and for a session whose header
-- holds none (written by an older build) what a scan of its transcript found. Rows are never
-- taken away but with the session's set (a set only grows): the sessions naming a session's
-- sidecars are one range.
CREATE TABLE offload_refs (
    source TEXT NOT NULL,
    session TEXT NOT NULL,
    PRIMARY KEY (source, session)
) WITHOUT ROWID;
CREATE INDEX offload_refs_session ON offload_refs(session);
-- The sessions whose set is known: from their header (`ordinal` NULL), or from a scan of
-- their transcript at `ordinal` (their `projected_ordinal` then; a session projected past it
-- is unknown again), under the reference rules `rules` (`offload_sources::RULES`; a set of
-- other rules is unknown). A listed session without a row is unknown: no prune runs until it
-- is scanned.
CREATE TABLE offload_known (
    session TEXT PRIMARY KEY,
    ordinal INTEGER,
    rules INTEGER NOT NULL
) WITHOUT ROWID;
-- A copy of a conversation being made into `session` from `source` by the process of boot
-- `boot` (`offloadInheriting`): only the boot that owns the data dir now is still making it.
CREATE TABLE offload_marks (
    session TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    boot TEXT NOT NULL
) WITHOUT ROWID;

-- Prompt history (the `promptHistoryList` of 1.4.5): every visible `user` message row's
-- prompt text, keyed by the JS rule `text.trim().replace(/\s+/g, ' ')`.
-- prompt_occurrences holds every occurrence (superseded by rewinds like history rows);
-- prompt_history holds, per key, the newest live occurrence, so the newest 50 distinct
-- prompts are one index range.
CREATE TABLE prompt_occurrences (
    session TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    key TEXT NOT NULL,
    text TEXT NOT NULL,
    superseded_rev INTEGER,
    PRIMARY KEY (session, ordinal)
) WITHOUT ROWID;
CREATE INDEX prompt_occurrences_key ON prompt_occurrences(session, key, ordinal);
CREATE TABLE prompt_history (
    session TEXT NOT NULL,
    key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (session, key)
) WITHOUT ROWID;
CREATE INDEX prompt_history_recent ON prompt_history(session, ordinal);

-- Thread-scope op lookup (P §9.2); the record at (file_no, frame_offset) carries the op.
CREATE TABLE thread_ops (
    session TEXT NOT NULL,
    op_id TEXT NOT NULL,
    method TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('applied','rejected','fenced','externalPending','externalUnknown')),
    ordinal INTEGER NOT NULL,
    file_no INTEGER NOT NULL,
    frame_offset INTEGER NOT NULL,
    frame_len INTEGER NOT NULL,
    PRIMARY KEY (session, op_id)
) WITHOUT ROWID;

-- The first acceptance of each client submission of a session (`projection::receipt`): the answer its send got, which a
-- retry of the same `clientSubmissionId` is given for the thread's life. First write wins; a rewind or clear leaves it.
CREATE TABLE submissions (
    session TEXT NOT NULL,
    submission_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    answer TEXT NOT NULL,
    PRIMARY KEY (session, submission_id)
) WITHOUT ROWID;
