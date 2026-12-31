import { DESKTOP_CAPABILITIES, DESKTOP_READ_CAPABILITIES } from '../shared/contract-capabilities';
import { FILE_DOWNLOAD_RANGES_IN_FLIGHT } from '../shared/file-downloads';

// Visualize commands by what they do (keyed at the dispatch site): a card's picture is read, and the panel's own commands show,
// close or report something and touch no file; they keep their order among themselves. `restore`, `export` and `network` stay
// ordinary mutations.
const VISUALIZE_THUMBNAIL_CALL = 'visualizeCommand:thumbnail';
const VISUALIZE_PANEL_CALL = 'visualizeCommand:panel';
const VISUALIZE_PANEL_ACTIONS: ReadonlySet<unknown> = new Set([
  'activate',
  'close',
  'version',
  'history',
  'reopen',
  'render',
  'blocked',
]);

const PARALLEL_READS = new Set([
  'getSnapshot',
  'listProjects',
  'listAgentPool',
  'listProjectDir',
  'listHostDirectories',
  'statProjectFile',
  // Remote file preview: its meta read (its ranges ride PREVIEW_RANGE_READS).
  'previewProjectFile',
  // `mutation: none` on the core (methods.rs): a page lease only its own URL uses (serve.rs `lease_url`), and the undo plan
  // (undo_to_point "preview (read-only)").
  'localPageUrl',
  'previewUndo',
  // Validated to read-only capabilities (ipc-validation) and served by the
  // control session's read path, so it need not fence later calls.
  'readCapabilities',
  'gitStatus',
  'gitDiff',
  'gitLog',
  'gitBranches',
  'gitShow',
  'gitShowDiff',
  VISUALIZE_THUMBNAIL_CALL,
  // A phone's resume reads. As unknown-method barriers each one waited for
  // every in-flight read (a 3-6s usage sweep) and then ran one at a time,
  // holding the transcript's getSnapshot ~3s behind them.
  'readSettings',
  // Two round trips of plain reads: as an unknown-method barrier it held every call behind it for them.
  'getNotificationPreferences',
  'readActivityRailPins',
  'activityRailMovesAll',
  'readMarkdownDefaultView',
  'readReplyStyle',
  'readHostDisplayPreferences',
  'getUpdaterState',
  'viewerDevice',
  'getTaskWorkspace',
  'gitCliStatus',
  'libreOfficeStatus',
  // A control-session read (session-host-transport READ_CAPABILITIES). As an
  // unknown-method barrier it waited for a 3.7s catalog read and held the
  // thirteen resume reads queued after it.
  'getQuotaAutoResume',
  // `mutation: none` on the core.
  'storage/getStorageSummary',
  'storage/listStorageItems',
  'storage/previewStorageClean',
  // A log line: it must not hold the reads a start still has out.
  'reportConnectionTimeline',
]);

// The model catalog is 140 KB and takes seconds while a provider is slow or offline; in the general lane one boot-time load held 14 calls for 3.7s.
const CATALOG_READS = new Set(['listProviderModels']);

// The session list is 400 KB for 2,000 sessions, in pages asked for one after the other: seconds on a slow link. In the general lane
// every call that is no known read waited for all of it and held what came after, a restored conversation's rows included. What a call
// changes meanwhile outranks the list (remote-roster-feed.ts `edges`).
const SESSION_LIST_READS = new Set(['listSessions']);

const SEARCH_READS = new Set(['searchProjectFiles']);

/** Read-only capabilities that sweep providers' quota APIs or the usage
 *  ledger (seconds per call): they ride the slow-read lane. */
const SLOW_READ_CAPABILITIES: ReadonlySet<string> = new Set([
  'getUsageDashboard',
  'getQuotaHistory',
  'getUsageStats',
  'getUsageRequests',
  // The agents panel's ledger read (3-6s per call, one per listed session):
  // in the general lane a burst of them took every slot and held the panel's
  // own listAgents / gitStatus reads ~2.5s behind them.
  'getSessionUsage',
]);
/** Lane key of a capability call naming one of {@link SLOW_READ_CAPABILITIES}. */
const SLOW_CAPABILITY_READ_CALL = 'readCapabilities:slow';

// A review row's own patch, keyed by capability at the dispatch site.
const REVIEW_FILE_PATCH_CALLS: ReadonlySet<string> = new Set([
  'invokeCapability:getSessionReviewFilePatch',
  'invokeCapability:getTurnReviewFilePatch',
]);

// A turn's changes card read (TurnChangesCard.tsx): one per card a conversation mounts, read beside the slow reads,
// all of a view at once, so a card never waits on a worktree diff or a patch read.
const TURN_CHANGES_CALL = 'invokeCapability:getTurnChanges';
const TURN_CHANGES_PATCH_CALL = `${TURN_CHANGES_CALL}+patch`;
const TURN_CHANGES_CONCURRENCY = 6;

// The whole session's diff, read by the changes pane.
const SESSION_REVIEW_CALL = 'invokeCapability:getSessionReviewDiff';

// Whole-Project index walks, text greps and document page renders take seconds, occasionally minutes.
const SLOW_READS = new Set([
  'searchWorkspaceText',
  // Full-text scan of every stored conversation (session_search schema).
  'searchSessionContent',
  'previewDocumentPages',
  // A page rendered in the PC's hidden window (up to 4s, file-snapshot.ts); `mutation: none`, its cache is its own.
  'captureFileSnapshot',
  // PNG/PDF exports (rendered in a hidden window into a temp file; nothing in the project changes).
  'visualizeExport',
  // GitHub CLI reads (gh process + GitHub API round trip). Observed at 20s as
  // an unknown-method barrier, holding Settings reads ~10s behind it.
  'githubCliStatus',
  'githubCliAccount',
  // Stats files (possibly on network shares) and may search transcripts for a
  // linking reply; its only effect is an in-memory file grant. Seen at 186s as
  // a barrier, holding submitToSession/readSettings behind it.
  'resolveLocalPaths',
  'ghPrList',
  'ghPrView',
  'ghPrDiff',
  // Keyed by capability at the dispatch site: a worktree diff read, and a
  // turn's recorded changes with their patch text (it can be large).
  'invokeCapability:getTurnReviewDiff',
  SESSION_REVIEW_CALL,
  TURN_CHANGES_PATCH_CALL,
  // Review panel reads: each walks or diffs the worktree (a git process per
  // call, many per refresh), so a snapshot read must not wait behind them.
  'gitReview',
  'gitReviewDiff',
  'gitReviewDiffs',
  ...[...REVIEW_FILE_PATCH_CALLS],
  SLOW_CAPABILITY_READ_CALL,
]);

// A download's range reads (renderer/file-download-transfer.ts): several at once, in slots of their own, so a download never
// fences or crowds out the calls the screen waits on.
const DOWNLOAD_READS: ReadonlySet<string> = new Set(['fileDownloadRange']);

// A preview's ranges (remote-file-range.ts): a file's first range, then up to three read ahead within the page's shared
// byte budget. A range read ahead holds its share of that budget until it is answered, so it waits for a slot only behind other
// ranges, never behind an interactive call or a bulk read that itself waits for the budget.
const PREVIEW_RANGE_READS: ReadonlySet<string> = new Set(['previewProjectFileRange', 'visualizePaneRange']);
// The three ranges read ahead and one file's first range.
const PREVIEW_RANGE_CONCURRENCY = 4;

// What a visualize pane is opened with, in slots of their own: no worktree diff, quota sweep or write a phone has out holds the
// pane back. A file changed after a pane read it is announced as a new revision, which reads it again, so these and the pane's
// ranges wait for no write.
const PANE_READS: ReadonlySet<string> = new Set(['visualizePaneFile', 'visualizePaneAssets', 'visualizePaneInline']);
// The panel's tab list, as free of the other calls as its panes: it waits only for the visualize commands asked before it, whose
// result it shows.
const TAB_LIST_CALL = 'visualizeState';
const VISUALIZE_COMMAND_CALL = 'visualizeCommand';
const TAB_LIST_CONCURRENCY = 2;
// A project's page in the full-window viewer, in the panes' slots: nothing reads it again, so it waits for the writes before it.
const PAGE_READS: ReadonlySet<string> = new Set(['previewProjectPage', 'previewProjectPageFiles']);
// The panes of two split tabs.
const PANE_CONCURRENCY = 6;
// A PDF or Office pane's page images: the PC renders each.
const PANE_PAGE_READS: ReadonlySet<string> = new Set(['visualizePanePages']);
const PANE_PAGE_CONCURRENCY = 3;

// A local file read whole for an attachment, or a file of a schedule or webhook opened (remote-protocol-attachments.ts): its ranges
// wait for the same byte budget as previews, so it holds no general slot and fences no preview range while it waits.
const LOCAL_FILE_READS: ReadonlySet<string> = new Set(['readLocalFile', 'readStoredFile']);
const LOCAL_FILE_CONCURRENCY = 2;

// A file read whole into the editor, a conversation's pictures and the icons of its sites: seconds on a slow link, in slots of
// their own. A call that may change files still waits for the ones asked before it.
const FILE_READS: ReadonlySet<string> = new Set(['readProjectFile', 'readAttachmentThumbnail', 'browserPageIdentity']);
const FILE_READ_CONCURRENCY = 4;

// Rows of a conversation read for the person looking at them, in slots of their own: one the PC is slow to answer holds no other
// call, and least of all the conversation's own pages.
const TRANSCRIPT_READS: ReadonlySet<string> = new Set(['readTranscriptItem', 'readTranscriptHistory']);
const TRANSCRIPT_READ_CONCURRENCY = 2;

// What the user does in a conversation changes no file, so it waits for no file read.
const CONVERSATION_CALLS: ReadonlySet<string> = new Set([
  'prefetchSession',
  'submitToSession',
  'submitNewTask',
  'abortSession',
  'takeOverTurn',
  'markSessionRead',
]);

// An answer a running turn or command waits for: it names the request it answers, so its order among other calls says nothing, and
// a message still uploading its pictures must not hold it.
const TURN_ANSWERS: ReadonlySet<string> = new Set([
  'resolveToolApprovalForSession',
  'answerApprovalNotification',
  'provideSecretInput',
  'provideHandoffValue',
  'answerShellPrompt',
  'actOnShellPrompt',
]);

// A picked picture's original on its way to the PC (composer-attachments.ts `stageOriginalImage`): megabytes that change nothing
// another call reads. The message that names it waits for it in the composer.
const UPLOADS: ReadonlySet<string> = new Set(['invokeCapability:stageAttachmentOriginal']);

// The steps of a download beside its ranges: a grant changes nothing another call reads, and a folder's is zipped first.
const DOWNLOAD_STEPS: ReadonlySet<string> = new Set([
  'attachmentOpen',
  'fileDownloadAuthorize',
  'fileDownloadBegin',
  'fileDownloadFinish',
  'fileDownloadAbort',
]);
const BESIDE_CONCURRENCY = 4;

// The remote browser's live view and input: they change nothing another call reads, and on a slow link each is a round trip, so nothing
// waits for them and they wait for no other call.
// The subscription, whose lease lapses 4 s after its last renewal: its calls wait only for each other.
const VIEW_STREAM_CALL = 'browserRemoteStream';
// A signal of the view's connection, one at a time, behind the stream calls asked before it: the PC refuses one whose stream it does not know.
const VIEW_SIGNAL_CALL = 'browserRemoteWebrtcSignal';
// Input and what else the pane tells the page, tabs included: one page's controls leave in the order they were asked. With an order
// beside it (`runQueued`) one makes room for the next as it leaves; without one it does once it is answered.
const VIEW_CONTROL_CALL = 'browserRemoteControl';
const VIEW_ORDERED_CONTROL_CALL = `${VIEW_CONTROL_CALL}+ordered`;
// A frame was painted: one way, and nothing's order depends on it.
const VIEW_ACK_CALL = 'browserRemoteStreamAck';
// What else the browser panel asks. Its reads run side by side; a tab or page it changes keeps its place among them.
const BROWSER_PANEL_READS: ReadonlySet<string> = new Set([
  'browserRemoteTabs',
  'browserRemoteScreenDisplays',
  'browserHistorySearch',
  'browserCredentialSuggestions',
  'browserProfileImportSources',
]);
const BROWSER_PANEL_CALLS: ReadonlySet<string> = new Set([
  ...BROWSER_PANEL_READS,
  'browserRemoteTabOpen',
  'browserRemoteTabClose',
  'browserReleasePage',
]);
/** Where the reader of a conversation is: it changes only what this phone is sent of it, one request at a time in the order asked
 *  (protocol-client `moveTranscriptWindow`), which also lets a later place replace one still waiting. In the general lane it waited for
 *  every read out, until its deadline told the reader that the rows could not be loaded. One its caller gave up on is not sent: a
 *  later place went out before it. */
const READER_MOVE_CALL = 'moveTranscriptWindow';
// Behind the stream calls asked before them: a renewal that arrives after its page was released would open the page again.
const PAGE_RELEASES: ReadonlySet<string> = new Set(['browserRemoteTabClose', 'browserReleasePage']);
// It fills in the tab shown, so it keeps its place among the controls.
const CREDENTIAL_FILL_CALL = 'browserCredentialFill';
/** Changes that hold a lane of the browser panel no longer than their caller waits (the router's deadline): one the PC never answers
 *  would hold every later one. One still waiting then never leaves. */
const BROWSER_CHANGES: ReadonlySet<string> = new Set([
  VIEW_STREAM_CALL,
  VIEW_SIGNAL_CALL,
  VIEW_CONTROL_CALL,
  VIEW_ORDERED_CONTROL_CALL,
  CREDENTIAL_FILL_CALL,
  ...PAGE_RELEASES,
  'browserRemoteTabOpen',
]);
export const endsWithItsCaller = (method: string): boolean =>
  BROWSER_CHANGES.has(method) || method === READER_MOVE_CALL;
// Runs until the import has ended; its progress is pushed.
const BROWSER_IMPORT_CALL = 'browserProfileImportStart';

// A transcription runs for seconds.
const VOICE_CALLS: ReadonlySet<string> = new Set([
  'invokeCapability:transcribeAudio',
  'invokeCapability:prepareTranscription',
]);

// A /btw side question waits on a whole model response and changes no state
// another call reads. As a general-lane barrier it would hold every later
// call — its own cancelSide included — so it runs in a lane of its own.
const SIDE_QUESTION_CALLS: ReadonlySet<string> = new Set(['invokeCapability:askSide']);
// Its cancel stays an ordinary general-lane call; queued under this key it
// also withdraws that session's side questions still waiting for a slot.
const SIDE_QUESTION_CANCEL_CALL = 'invokeCapability:cancelSide';

// An open context dialog's `whenCounted` read, answered once the core has counted: beside every other call, as nothing waits for it.
const CONTEXT_COUNTED_CALL = 'invokeCapability:contextStatus+counted';

/** The session a /btw call belongs to, and how a queued side question that a
 *  cancel or a newer side question of that session superseded before it
 *  started is answered (it never runs). */
export type SideQuestionCall = { sessionId: string; superseded?: () => Promise<void> };

/** A search call's identity for newest-wins: a queued call under the same key
 *  that has not started yet is answered by `superseded` and never runs. */
export type LatestCall = { latest: string; superseded?: () => Promise<void> };

const TERMINAL_METHODS = new Set([
  'termEnsure',
  'termAttach',
  'termProfiles',
  'termWrite',
  'termResize',
  'termDispose',
]);

type CallLane = ReturnType<typeof createCallLane>;

const abortError = (): DOMException => new DOMException('The operation was aborted.', 'AbortError');

const supersedeWaiting = (waitingByKey: Map<string, Set<() => void>>, key: string): void => {
  const waiting = waitingByKey.get(key);
  waitingByKey.delete(key);
  for (const supersede of waiting || []) supersede();
};

// Withdrawn while it waits, either for a lane slot or for the mutations
// queued before it (`general`'s writes); a newer call under its key (or a
// cancel) supersedes it.
const runLatest = (
  general: CallLane,
  lane: CallLane,
  waitingByKey: Map<string, Set<() => void>>,
  key: string,
  method: string,
  task: () => Promise<void>,
  superseded: (() => Promise<void>) | undefined
): Promise<void> => {
  supersedeWaiting(waitingByKey, key);
  const writes = general.writesSettled();
  return new Promise<void>((resolve, reject) => {
    let state: 'waiting' | 'started' | 'superseded' = 'waiting';
    const supersede = (): void => {
      if (state !== 'waiting') return;
      state = 'superseded';
      Promise.resolve()
        .then(superseded)
        .then(() => resolve(), reject);
    };
    const waiting = waitingByKey.get(key) || new Set<() => void>();
    waiting.add(supersede);
    waitingByKey.set(key, waiting);
    lane
      .run(method, async () => {
        await writes;
        if (state !== 'waiting') return;
        state = 'started';
        waiting.delete(supersede);
        if (!waiting.size && waitingByKey.get(key) === waiting) waitingByKey.delete(key);
        await task();
      })
      .then(
        () => {
          if (state === 'started') resolve();
        },
        (error: unknown) => {
          if (state === 'superseded') return;
          waiting.delete(supersede);
          reject(error);
        }
      );
  });
};

export function createRemoteCallQueue(
  concurrency = 4,
  slowConcurrency = 2,
  voiceConcurrency = 2,
  searchConcurrency = 2
) {
  const general = createCallLane(concurrency);
  const slow = createCallLane(slowConcurrency);
  const voice = createCallLane(voiceConcurrency);
  const side = createCallLane(2);
  const catalog = createCallLane(2);
  const sessionList = createCallLane(2);
  const search = createCallLane(searchConcurrency);
  const terminal = createCallLane(1);
  const turnChanges = createCallLane(TURN_CHANGES_CONCURRENCY);
  const download = createCallLane(FILE_DOWNLOAD_RANGES_IN_FLIGHT);
  const previewRanges = createCallLane(PREVIEW_RANGE_CONCURRENCY);
  const paneReads = createCallLane(PANE_CONCURRENCY);
  const panePages = createCallLane(PANE_PAGE_CONCURRENCY);
  const panel = createCallLane(1);
  const tabLists = createCallLane(TAB_LIST_CONCURRENCY);
  const localFiles = createCallLane(LOCAL_FILE_CONCURRENCY);
  const fileReads = createCallLane(FILE_READ_CONCURRENCY);
  const transcriptReads = createCallLane(TRANSCRIPT_READ_CONCURRENCY);
  const turnAnswers = createCallLane(BESIDE_CONCURRENCY);
  const uploads = createCallLane(BESIDE_CONCURRENCY);
  const downloadSteps = createCallLane(BESIDE_CONCURRENCY);
  const counted = createCallLane(BESIDE_CONCURRENCY);
  const viewStreams = createCallLane(1);
  const viewSignals = createCallLane(1);
  const viewControls = createCallLane(1, true);
  const browserPanel = createCallLane(BESIDE_CONCURRENCY);
  const browserImports = createCallLane(1);
  const lanes = [
    general,
    slow,
    voice,
    side,
    catalog,
    sessionList,
    search,
    terminal,
    turnChanges,
    download,
    previewRanges,
    paneReads,
    panePages,
    panel,
    tabLists,
    localFiles,
    fileReads,
    transcriptReads,
    turnAnswers,
    uploads,
    downloadSteps,
    counted,
    viewStreams,
    viewSignals,
    viewControls,
    browserPanel,
    browserImports,
  ];
  // key -> supersede hooks of the calls under that key not yet started: a
  // session's side questions, or one search scope's queries.
  const waitingSide = new Map<string, Set<() => void>>();
  const waitingSearch = new Map<string, Set<() => void>>();
  // Settles once every visualize command asked so far has ended, whichever lane it runs in.
  let tabCommands: Promise<void> = Promise.resolve();
  const tabCommand = (running: Promise<void>): Promise<void> => {
    tabCommands = Promise.allSettled([tabCommands, running]).then(() => undefined);
    return running;
  };
  return {
    /** `signal`: a read, or a change of the browser panel, whose caller stopped waiting leaves its lane at once: never run if it still waits, its slot freed if it
     *  runs (a request already sent cannot be taken back; its answer is dropped). */
    run(
      method: string,
      task: () => Promise<void>,
      call?: SideQuestionCall | LatestCall,
      signal?: AbortSignal
    ): Promise<void> {
      if (TERMINAL_METHODS.has(method)) return terminal.run(method, task);
      if (TURN_ANSWERS.has(method)) return turnAnswers.run(method, task);
      if (method === VIEW_STREAM_CALL) return viewStreams.run(method, task, signal);
      if (method === VIEW_CONTROL_CALL || method === CREDENTIAL_FILL_CALL)
        return viewControls.run(method, task, signal);
      if (method === VIEW_ORDERED_CONTROL_CALL)
        return viewControls.run(
          method,
          async () => {
            void task();
          },
          signal
        );
      if (method === VIEW_SIGNAL_CALL) {
        const streams = viewStreams.writesSettled();
        return viewSignals.run(
          method,
          async () => {
            await streams;
            await task();
          },
          signal
        );
      }
      if (PAGE_RELEASES.has(method)) {
        const streams = viewStreams.writesSettled();
        return browserPanel.run(
          method,
          async () => {
            await streams;
            await task();
          },
          signal
        );
      }
      if (BROWSER_PANEL_CALLS.has(method)) return browserPanel.run(method, task, signal);
      if (method === BROWSER_IMPORT_CALL) return browserImports.run(method, task);
      if (method === VISUALIZE_PANEL_CALL) return tabCommand(panel.run(method, task));
      if (method === TAB_LIST_CALL) {
        const commands = tabCommands;
        return tabLists.run(
          method,
          async () => {
            await commands;
            await task();
          },
          signal
        );
      }
      if (TRANSCRIPT_READS.has(method)) return transcriptReads.run(method, task, signal);
      if (PANE_READS.has(method)) return paneReads.run(method, task, signal);
      if (PANE_PAGE_READS.has(method)) return panePages.run(method, task, signal);
      if (method === 'visualizePaneRange') return previewRanges.run(method, task, signal);
      if (call && 'sessionId' in call && call.sessionId) {
        if (method === SIDE_QUESTION_CANCEL_CALL) supersedeWaiting(waitingSide, call.sessionId);
        else if (SIDE_QUESTION_CALLS.has(method))
          return runLatest(general, side, waitingSide, call.sessionId, method, task, call.superseded);
      }
      if (call && 'latest' in call && SEARCH_READS.has(method)) {
        return runLatest(general, search, waitingSearch, call.latest, method, task, call.superseded);
      }
      let lane: CallLane | null = null;
      if (method === TURN_CHANGES_CALL) lane = turnChanges;
      else if (SLOW_READS.has(method)) lane = slow;
      else if (VOICE_CALLS.has(method)) lane = voice;
      else if (SIDE_QUESTION_CALLS.has(method)) lane = side;
      else if (CATALOG_READS.has(method)) lane = catalog;
      else if (SESSION_LIST_READS.has(method)) lane = sessionList;
      else if (SEARCH_READS.has(method)) lane = search;
      else if (DOWNLOAD_READS.has(method)) lane = download;
      else if (PREVIEW_RANGE_READS.has(method)) lane = previewRanges;
      else if (PAGE_READS.has(method)) lane = paneReads;
      else if (LOCAL_FILE_READS.has(method)) lane = localFiles;
      else if (FILE_READS.has(method)) lane = fileReads;
      else if (UPLOADS.has(method)) lane = uploads;
      else if (DOWNLOAD_STEPS.has(method)) lane = downloadSteps;
      else if (method === CONTEXT_COUNTED_CALL) lane = counted;
      if (!lane) {
        if (isRead(method) || CONVERSATION_CALLS.has(method)) return general.run(method, task, signal);
        const reads = fileReads.pending();
        const running = reads
          ? general.run(method, async () => {
              await reads;
              await task();
            })
          : general.run(method, task, signal);
        return method === VISUALIZE_COMMAND_CALL ? tabCommand(running) : running;
      }
      const writes = general.writesSettled();
      return lane.run(
        method,
        async () => {
          await writes;
          await task();
        },
        signal
      );
    },
    /** Test/diagnostic seam: calls queued and running in every lane, and the
     *  newest-wins keys still holding waiting calls. */
    stats(): { queued: number; active: number; waitingKeys: number } {
      let queued = 0;
      let active = 0;
      for (const lane of lanes) {
        const counts = lane.stats();
        queued += counts.queued;
        active += counts.active;
      }
      return { queued, active, waitingKeys: waitingSide.size + waitingSearch.size };
    },
    close(): void {
      for (const lane of lanes) lane.close();
    },
  };
}

/** Whether `method` runs beside the calls of its lane; any other is a barrier there. */
const isRead = (method: string): boolean =>
  PARALLEL_READS.has(method) ||
  method === TURN_CHANGES_CALL ||
  SLOW_READS.has(method) ||
  CATALOG_READS.has(method) ||
  SESSION_LIST_READS.has(method) ||
  SEARCH_READS.has(method) ||
  VOICE_CALLS.has(method) ||
  SIDE_QUESTION_CALLS.has(method) ||
  DOWNLOAD_READS.has(method) ||
  PREVIEW_RANGE_READS.has(method) ||
  PANE_READS.has(method) ||
  method === TAB_LIST_CALL ||
  PAGE_READS.has(method) ||
  PANE_PAGE_READS.has(method) ||
  LOCAL_FILE_READS.has(method) ||
  FILE_READS.has(method) ||
  TRANSCRIPT_READS.has(method) ||
  TURN_ANSWERS.has(method) ||
  UPLOADS.has(method) ||
  DOWNLOAD_STEPS.has(method) ||
  method === CONTEXT_COUNTED_CALL ||
  BROWSER_PANEL_READS.has(method);

/** `chained`: each call acts on what the one before it left (a page control on the tab chosen before it), so a call that ran out of time ends those
 *  waiting behind it with its own error. */
function createCallLane(concurrency: number, chained = false) {
  type Entry = {
    read: boolean;
    run: () => Promise<void>;
    resolve: () => void;
    reject: (error: unknown) => void;
    signal?: AbortSignal;
    /** Takes the entry out of the queue while it still waits for a slot. */
    withdraw: () => void;
  };
  const queued: Entry[] = [];
  let active = 0;
  let writing = false;
  let closed = false;
  // Settles once every mutation queued so far has finished or been dropped.
  let lastWrite: Promise<void> = Promise.resolve();
  let lastCall: Promise<void> = Promise.resolve();
  const pump = (): void => {
    if (closed || writing) return;
    while (queued.length && active < concurrency) {
      const next = queued[0];
      if (!next.read && active > 0) return;
      queued.shift();
      next.signal?.removeEventListener('abort', next.withdraw);
      active += 1;
      writing = !next.read;
      let over = false;
      const end = (): void => {
        if (over) return;
        over = true;
        next.signal?.removeEventListener('abort', stop);
        active -= 1;
        writing = false;
        pump();
      };
      const stop = (): void => {
        next.reject(abortError());
        endBehind(next, 0);
        end();
      };
      next.signal?.addEventListener('abort', stop, { once: true });
      void Promise.resolve().then(next.run).then(next.resolve, next.reject).finally(end);
      if (writing) return;
    }
  };
  /** An overdue call of a chained lane takes the calls waiting from `at` on with it; one its own caller stopped takes none. */
  const endBehind = ({ signal }: Entry, at: number): void => {
    const reason: unknown = signal?.reason;
    if (!chained || (reason as Error | undefined)?.name === 'AbortError') return;
    for (const entry of queued.splice(at)) {
      entry.signal?.removeEventListener('abort', entry.withdraw);
      entry.reject(reason);
    }
  };
  return {
    run(method: string, task: () => Promise<void>, signal?: AbortSignal): Promise<void> {
      if (closed) return Promise.reject(new Error('Remote client disconnected.'));
      const read = isRead(method);
      // Any other mutation holds its place to the end: what is queued after it relies on its order.
      const stops = read || BROWSER_CHANGES.has(method) ? signal : undefined;
      if (stops?.aborted) return Promise.reject(abortError());
      const result = new Promise<void>((resolve, reject) => {
        const entry: Entry = {
          read,
          run: task,
          resolve,
          reject,
          signal: stops,
          withdraw: () => {
            const at = queued.indexOf(entry);
            reject(abortError());
            if (at < 0) return;
            queued.splice(at, 1);
            endBehind(entry, at);
          },
        };
        queued.push(entry);
        stops?.addEventListener('abort', entry.withdraw, { once: true });
      });
      const ended = result.then(
        () => undefined,
        () => undefined
      );
      // One withdrawn ends before those queued ahead of it.
      if (!read) lastWrite = Promise.all([lastWrite, ended]).then(() => undefined);
      lastCall = Promise.all([lastCall, ended]).then(() => undefined);
      pump();
      return result;
    },
    writesSettled(): Promise<void> {
      return lastWrite;
    },
    /** Settles once every call queued so far has; null when none is out. */
    pending(): Promise<void> | null {
      return queued.length || active ? lastCall : null;
    },
    stats(): { queued: number; active: number } {
      return { queued: queued.length, active };
    },
    close(): void {
      closed = true;
      for (const entry of queued.splice(0)) entry.reject(new Error('Remote client disconnected.'));
    },
  };
}

/** Node's answer to a search a newer query replaced before it started (remote-relay-client-calls.ts `SEARCH_SUPERSEDED`). */
const SEARCH_SUPERSEDED = 'Search superseded by a newer query.';

const queues = new WeakMap<object, ReturnType<typeof createRemoteCallQueue>>();

/** The queue of one phone connection (`host.ctx`): created with the first call, shared by every adapter. */
function callQueueFor(connection: object): ReturnType<typeof createRemoteCallQueue> {
  let queue = queues.get(connection);
  if (!queue) {
    queue = createRemoteCallQueue();
    queues.set(connection, queue);
  }
  return queue;
}

/** Node's answer to a /btw side question its session's cancel (or a newer side question) overtook (remote-relay-client-calls.ts). */
const SIDE_QUESTION_CANCELED = 'Side question canceled.';

const KNOWN_CAPABILITIES: ReadonlySet<string> = new Set(DESKTOP_CAPABILITIES);
const READ_CAPABILITIES: ReadonlySet<string> = new Set(DESKTOP_READ_CAPABILITIES);

/** Names the capabilities behind a capability call (remote-relay-client-calls.ts `callCapabilities`): only allow-listed names, never args. */
function callCapabilities(method: string, params: unknown): string[] {
  if (method !== 'invokeCapability' && method !== 'readCapabilities') return [];
  const input = Array.isArray(params) ? params[0] : undefined;
  const requests = Array.isArray(input) ? input : [input];
  return requests.slice(0, 8).map((request) => {
    const name = (request as { capability?: unknown } | null)?.capability;
    return typeof name === 'string' && KNOWN_CAPABILITIES.has(name) ? name : 'unknown';
  });
}

/** The per-minute call summary key: the method, plus its capability names (`remoteCallStatName`), or a visualize command's kind. */
function remoteCallStatName(method: string, params: unknown): string {
  if (method === 'visualizeCommand') {
    const action = (Array.isArray(params) ? (params[0] as { action?: unknown } | null) : null)?.action;
    if (action === 'thumbnail') return VISUALIZE_THUMBNAIL_CALL;
    return VISUALIZE_PANEL_ACTIONS.has(action) ? VISUALIZE_PANEL_CALL : method;
  }
  const capabilities = callCapabilities(method, params);
  if (!capabilities.length) return method;
  const name = `${method}:${capabilities.join('+')}`;
  const args = (Array.isArray(params) ? (params[0] as { args?: unknown } | null)?.args : null) as unknown;
  const options = Array.isArray(args)
    ? (args[0] as { known?: unknown; patch?: unknown; whenCounted?: unknown } | null)
    : null;
  if (name === 'invokeCapability:contextStatus') return options?.whenCounted === true ? CONTEXT_COUNTED_CALL : name;
  if (name !== 'invokeCapability:getTurnReviewDiff' && name !== TURN_CHANGES_CALL) return name;
  if (name === TURN_CHANGES_CALL) return options?.patch === true ? TURN_CHANGES_PATCH_CALL : name;
  return typeof options?.known === 'string' ? `${name}+tagged` : name;
}

/** The lane key of a call: its method, or for a capability call the capability name when that capability rides a slow-read, voice or
 *  side-question lane (`remoteCallQueueKey`). */
function remoteCallQueueKey(method: string, statName: string): string {
  if (statName.startsWith('invokeCapability:getTurnReviewDiff')) return 'invokeCapability:getTurnReviewDiff';
  if (
    statName === SESSION_REVIEW_CALL ||
    statName === TURN_CHANGES_CALL ||
    statName === TURN_CHANGES_PATCH_CALL ||
    statName === VISUALIZE_THUMBNAIL_CALL ||
    statName === VISUALIZE_PANEL_CALL ||
    REVIEW_FILE_PATCH_CALLS.has(statName) ||
    VOICE_CALLS.has(statName) ||
    UPLOADS.has(statName) ||
    SIDE_QUESTION_CALLS.has(statName) ||
    statName === SIDE_QUESTION_CANCEL_CALL ||
    statName === CONTEXT_COUNTED_CALL
  ) {
    return statName;
  }
  if (method === 'invokeCapability' || method === 'readCapabilities') {
    const capabilities = statName.slice(method.length + 1).split('+');
    if (capabilities.every((name) => READ_CAPABILITIES.has(name))) {
      return capabilities.some((name) => SLOW_READ_CAPABILITIES.has(name))
        ? SLOW_CAPABILITY_READ_CALL
        : 'readCapabilities';
    }
  }
  return method;
}

/** A file-name search's newest-wins scope: the same root and the same result shape (`searchLatestCall`). */
function searchLatestKey(method: string, params: unknown[]): string | undefined {
  if (method !== 'searchProjectFiles') return undefined;
  const [root, , limit, includeIgnored, includeDirectories] = params;
  return typeof root === 'string'
    ? JSON.stringify([root, limit ?? null, includeIgnored === true, includeDirectories === true])
    : undefined;
}

/** The user's Retry of a transcript that did not arrive (`prefetchSession` with `retry`): it ends the attach that is out and
 *  opens the thread again, so it is the one call that waits for nothing that may itself be waiting for that attach. */
export const replacesAttach = (method: string, params: readonly unknown[]): boolean =>
  method === 'prefetchSession' && (params[3] as { retry?: unknown } | null | undefined)?.retry === true;

/** Shows the page a thread's state again from what this phone holds of it (one resume when it holds none). A conversation on screen
 *  waits for it, and nothing a queued call does is in what it answers. */
const SHOWN_STATE_CALL = 'refreshSessionState';

/** The calls that make another history of a session, by method or by capability. */
const HISTORY_REWRITES: ReadonlySet<unknown> = new Set([
  'undoToPoint',
  'abandonUndo',
  'repairSession',
  'rewindToItem',
  'clear',
]);

/** The session whose history `method` rewrites ('': the call names none), or undefined for any other call. */
function rewrittenSession(method: string, params: readonly unknown[]): unknown {
  if (HISTORY_REWRITES.has(method)) return params[0];
  if (method !== 'invokeCapability') return undefined;
  const request = params[0] as { capability?: unknown; sessionId?: unknown } | null | undefined;
  return HISTORY_REWRITES.has(request?.capability) ? (request?.sessionId ?? '') : undefined;
}

/** The last call of each session still out, by connection. */
type OpenCalls = WeakMap<object, Map<unknown, Promise<unknown>>>;
/** `prefetchSession`: what a reader asks of a conversation before it is attached is refused. */
const attaching: OpenCalls = new WeakMap();
/** What rewrites its history: rows read before it ends are those it takes away. */
const rewriting: OpenCalls = new WeakMap();

function whileOut<T>(calls: OpenCalls, connection: object, sessionId: unknown, running: Promise<T>): Promise<T> {
  const open = calls.get(connection) ?? new Map<unknown, Promise<unknown>>();
  calls.set(connection, open);
  const settled: Promise<unknown> = running
    .catch(() => undefined)
    .then(() => {
      if (open.get(sessionId) === settled) open.delete(sessionId);
    });
  open.set(sessionId, settled);
  return running;
}

/**
 * The one entry of a phone connection's calls into its queue, as Node's dispatch was (`remote-relay-client-calls.ts`, `callQueue.run`):
 * the router (remote-shim-protocol.ts) sends EVERY call of EVERY adapter through here, so a later chat mutation cannot overtake an
 * unfinished file mutation. The call's lane, its newest-wins search scope and its side-question session are read off the call itself,
 * as Node read them; `task` is the whole handler, its argument checks included, which run in the call's slot as Node's did.
 * A search or side question a newer one replaced before it started rejects with Node's text.
 * Four calls run beside the queue. The Retry of a transcript (`replacesAttach`): any call ahead of it, a read or a mutation, may hold
 * its slot until the attach the Retry replaces is answered. It changes nothing on the core but the thread's subscription.
 * `SHOWN_STATE_CALL`: behind the reads of a launch, a conversation already here stayed blank for as long. `READER_MOVE_CALL`, behind
 * its session's attach alone. The browser view's painted frames.
 */
export function runQueued<T>(
  connection: object,
  method: string,
  params: unknown[],
  task: () => T | Promise<T>,
  signal?: AbortSignal
): Promise<T> {
  const attach = attaching.get(connection)?.get(params[0]);
  if (method === READER_MOVE_CALL) return Promise.resolve(attach).then(task);
  if (TRANSCRIPT_READS.has(method)) {
    const rewrites = rewriting.get(connection);
    const before = [attach, rewrites?.get(params[0]), rewrites?.get('')].filter((call) => call !== undefined);
    if (before.length) return Promise.all(before).then(() => queuedCall(connection, method, params, task, signal));
  }
  const running = queuedCall(connection, method, params, task, signal);
  if (method === 'prefetchSession') return whileOut(attaching, connection, params[0], running);
  const rewritten = rewrittenSession(method, params);
  return rewritten === undefined ? running : whileOut(rewriting, connection, rewritten, running);
}

function queuedCall<T>(
  connection: object,
  method: string,
  params: unknown[],
  task: () => T | Promise<T>,
  signal?: AbortSignal
): Promise<T> {
  if (method === SHOWN_STATE_CALL || method === VIEW_ACK_CALL || replacesAttach(method, params))
    return Promise.resolve().then(task);
  return new Promise<T>((resolve, reject) => {
    const run = async (): Promise<void> => {
      try {
        resolve(await task());
      } catch (error) {
        reject(error);
      }
    };
    const sideSessionId = (params[0] as { sessionId?: unknown } | null | undefined)?.sessionId;
    const latest = searchLatestKey(method, params);
    let call: SideQuestionCall | LatestCall | undefined;
    if (typeof sideSessionId === 'string' && sideSessionId)
      call = { sessionId: sideSessionId, superseded: async () => reject(new Error(SIDE_QUESTION_CANCELED)) };
    else if (latest !== undefined) call = { latest, superseded: async () => reject(new Error(SEARCH_SUPERSEDED)) };
    const key =
      method === VIEW_CONTROL_CALL && params[2] != null
        ? VIEW_ORDERED_CONTROL_CALL
        : remoteCallQueueKey(method, remoteCallStatName(method, params));
    callQueueFor(connection).run(key, run, call, signal).catch(reject);
  });
}
