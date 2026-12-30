// The agent `visualize` tool's side-panel tabs, shared by main and renderer.
// Main owns the tab state; the renderer only draws it and reports the user's
// tab clicks and closes.
import { fileExtension } from './file-extension';
import { documentPreviewFormatForPath, filePreviewTypeForPath } from './file-preview';
import { type VisualizeAnnotation, visualizeAnnotations } from './visualize-annotations';

/** How one pane renders: HTML through the local page server, Office
 *  documents through their PDF conversion, the rest as native previews. */
export type VisualizePaneKind = 'html' | 'document' | 'pdf' | 'image' | 'audio' | 'video' | 'inline';

/** The pane kind a file renders as, or '' when visualize cannot show it. */
export function visualizeKindForPath(path: string): Exclude<VisualizePaneKind, 'inline'> | '' {
  const extension = fileExtension(path);
  if (extension === 'html' || extension === 'htm') return 'html';
  if (documentPreviewFormatForPath(path)) return 'document';
  return filePreviewTypeForPath(path)?.kind ?? '';
}

/** What `open` can render straight from `input.content`, with no file. */
export const VISUALIZE_INLINE_KINDS = ['mermaid', 'svg', 'chart', 'html', 'markdown'] as const;
export type VisualizeInlineKind = (typeof VISUALIZE_INLINE_KINDS)[number];

/** Direct-renderer content (`chart` = an ECharts option as JSON). */
export interface VisualizeInlineContent {
  kind: VisualizeInlineKind;
  source: string;
  title?: string;
  /** A paired device's snapshot leaves the source out (`source` is ''): the
   *  pane reads it with `visualizePaneInline` when it is shown. */
  deferred?: true;
}

/** Inline content with its source omitted (kind and title kept). */
export function deferInlineContent(inline: VisualizeInlineContent): VisualizeInlineContent {
  return {
    kind: inline.kind,
    source: '',
    ...(inline.title ? { title: inline.title } : {}),
    deferred: true,
  };
}

/** `state` with every inline source left out (kind and title kept): a
 *  device's snapshot lists every session's tabs, and the sources (up to
 *  512 KB each) were nearly all of it. */
export function withDeferredInline(state: VisualizeSessionState): VisualizeSessionState {
  return {
    ...state,
    tabs: state.tabs.map((tab) => ({
      ...tab,
      panes: tab.panes.map((pane) => (pane.inline ? { ...pane, inline: deferInlineContent(pane.inline) } : pane)),
    })),
  };
}

/** Largest inline `source`, in UTF-8 bytes. */
export const MAX_VISUALIZE_INLINE_BYTES = 512 * 1024;

export interface VisualizePaneView {
  kind: VisualizePaneKind;
  /** Set on `inline` panes: the content drawn by the sandboxed renderer. */
  inline?: VisualizeInlineContent;
  /** Static inline panes: the one-time id its render report must carry. The
   *  desktop window's and a remote client's are signed apart (a remote
   *  state never carries the desktop's). */
  renderId?: string;
  /** Small caption over the pane (the file name). */
  label: string;
  /** The target as the agent named it. */
  target: string;
  /** What the pane loads: a local page URL or a `mixdog-media:` preview URL. */
  url: string;
  /** Set when the pane shows a kept version (read-only), not the live file. */
  version?: number;
  /** The file relative to the tab's working directory (its name when it has
   *  none): what user feedback from the pane names. Absent on remote clients,
   *  whose `target` is already that path-free form. */
  file?: string;
}

/** One kept version of a tab's files (`n` counts up per tab from 1). */
export interface VisualizeVersionView {
  n: number;
  /** When it was kept (ms since epoch). */
  at: number;
  label?: string;
  /** The agent turns (start, end; ms since epoch) that ended on this version
   *  of the tab: a turn's card reads the version its turn produced from here,
   *  on any device and after any renderer reload. Kept with the version. */
  turns?: VisualizeVersionTurn[];
}

/** One agent turn's span, as the host saw it start and end. */
export interface VisualizeVersionTurn {
  since: number;
  end: number;
}

/** Most turns one version remembers. */
export const MAX_VERSION_TURNS = 20;

/** The version of `versions` whose turn contains `at` (ms): what the card of
 *  a call made at `at` stands for; 0 when no turn of this tab ended there. */
export function versionProducedAt(versions: readonly VisualizeVersionView[] | undefined, at: number): number {
  if (!versions || !at) return 0;
  // A turn start is seen a moment after its first call was made.
  const SLACK_MS = 2000;
  let found = 0;
  let foundEnd = Infinity;
  for (const version of versions) {
    for (const turn of version.turns ?? []) {
      if (turn.end >= at && turn.since - SLACK_MS <= at && turn.end < foundEnd) {
        found = version.n;
        foundEnd = turn.end;
      }
    }
  }
  return found;
}

/** Most versions a tab keeps; older ones are evicted first. */
export const MAX_VISUALIZE_VERSIONS = 20;

/** A tab's chat-card thumbnail: a downscaled PNG at most this wide and this
 *  large, carried in the tab state as a data URL. */
export const VISUALIZE_THUMBNAIL_MAX_WIDTH = 320;
export const VISUALIZE_THUMBNAIL_MAX_BYTES = 60 * 1024;
const THUMBNAIL_PREFIX = 'data:image/png;base64,';

/** `value` when it is a thumbnail data URL within the size cap, else ''. */
export function visualizeThumbnail(value: unknown): string {
  if (typeof value !== 'string' || !value.startsWith(THUMBNAIL_PREFIX)) return '';
  const data = value.slice(THUMBNAIL_PREFIX.length);
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(data)) return '';
  return Math.floor((data.length * 3) / 4) <= VISUALIZE_THUMBNAIL_MAX_BYTES ? value : '';
}

/** A short name of the picture `url` (a thumbnail data URL), the same only for the same picture: a PNG ends in the
 *  checksums of its pixels. */
export function visualizePictureId(url: string): string {
  return `${url.length}:${url.slice(-32)}`;
}

/** What went wrong in an HTML pane: an uncaught exception, an unhandled
 *  promise rejection, a CSP violation, a failed resource load (a 404 from the
 *  local page server), a failed page load, or a page's own console output. */
export type VisualizeProblemKind =
  | 'exception'
  | 'rejection'
  | 'csp'
  | 'asset-failed'
  | 'blocked-network'
  | 'blocked-navigation'
  | 'load'
  | 'console-error'
  | 'console-warn'
  /** An inline pane's content failed to render (Mermaid parse error, bad chart JSON…). */
  | 'render';

/** One distinct runtime problem of a tab's HTML pane, captured from page load
 *  on. `source` is project-relative (never a host path or a page-server URL). */
export interface VisualizeProblem {
  kind: VisualizeProblemKind;
  message: string;
  source: string;
  line: number;
  /** How many times this exact problem occurred since the last reload. */
  count: number;
  /** Index of the pane (in the tab's displayed panes) it came from. */
  pane: number;
  /** The kept version whose snapshot page it came from; absent for live. */
  version?: number;
}

/** Distinct problems kept per tab; later new ones are dropped until a reload. */
export const MAX_VISUALIZE_PROBLEMS = 20;

/** `source:line` of a problem (the line only when known). */
export function visualizeProblemLocation(problem: Pick<VisualizeProblem, 'source' | 'line'>): string {
  if (!problem.source) return '';
  const line = problem.line > 0 ? `:${problem.line}` : '';
  return `${problem.source}${line}`;
}

/** A page-server URL (`http://127.0.0.1:<port>/<token>/rel`) reduced to the
 *  project-relative `rel`; the port and lease token are host-local. */
export function localizeLoopbackUrls(text: string): string {
  return text.replace(/https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d+\/[\w-]{32}\//g, '');
}

export interface VisualizeTabView {
  id: string;
  label: string;
  /** Bumped on every reload, so the renderer remounts the panes. */
  revision: number;
  /** 1-3 panes shown side by side. */
  panes: VisualizePaneView[];
  /** The live files were removed: the panel shows a notice instead of the
   *  panes until they are back (the next revision). */
  missing?: true;
  /** Runtime problems of the tab's HTML panes; absent when there are none. */
  problems?: VisualizeProblem[];
  /** Outside network for the tab's HTML pages (on when a tab opens; the
   *  desktop user can switch it off, then only the page's own files load).
   *  A paired device's page frame follows it with its CSP. */
  networkAllowed?: true;
  /** Kept versions, oldest first (absent from hosts without history). */
  versions?: VisualizeVersionView[];
  /** The version shown instead of the live files; null = live. */
  version?: number | null;
  /** The shown version sits beside the live files (panes interleave
   *  version, live, version, live…). */
  compare?: boolean;
  /** The live files changed without being kept as a new version (too large,
   *  history full, or snapshot error), so live differs from the newest kept version. */
  liveUnkept?: true;
  /** While a kept version is shown: its kept page assets that differ from the
   *  current files, which a restore also overwrites, each by its path in its
   *  root (qualified with the root's folder name when two roots share it);
   *  a restore's `assets` confirm exactly these names. */
  restoreAssets?: string[];
  /** The chat card's picture of the tab (see `visualizeThumbnail`); absent
   *  until one could be taken. */
  thumbnail?: string;
  /** The version `thumbnail` shows (0 for a tab without versions): a card
   *  of another version never takes it. */
  thumbnailVersion?: number;
  /** On a paired device, in place of `thumbnail`: names the picture the host
   *  holds of `thumbnailVersion` (`visualizePictureId`), which a card on
   *  screen asks for. Absent from older hosts. */
  thumbnailId?: string;
  /** `thumbnail` (or the picture `thumbnailId` names) was drawn without the outside network the page may use, since that
   *  did not answer: shown meanwhile, never saved. Each question for such a picture draws another one. */
  thumbnailOffline?: true;
  /** The agent's annotation marks on the displayed panes (main draws them in
   *  the desktop window; a paired device draws them from here). */
  annotations?: VisualizeAnnotation[];
  /** The running turn's own tab, shown at the user's request as it was when
   *  asked: the turn is still writing it, and what acts on its content
   *  (a version, a restore, an export) waits for the turn's end. */
  turnWork?: true;
}

/** Most entries a session's "All visuals" list keeps; older ones fall out. */
export const MAX_VISUALIZE_HISTORY = 50;

/** One thing opened in a session (open or since closed): what the "All
 *  visuals" list shows. Path-free: `label` is already what a client may see. */
export interface VisualizeHistoryItem {
  /** Opaque; the `history` command names it. */
  id: string;
  label: string;
  kind: VisualizePaneKind | VisualizeInlineKind | 'split';
  /** Kept versions (as of closing, for a closed tab). */
  versions: number;
  /** When it was last opened (ms since epoch). */
  at: number;
  open: boolean;
}

/** One `visualize open` (its tool call id, `call`) of a finished turn whose
 *  tab (`tab`) had nothing left to show when that turn ended: closed, or its
 *  file gone. Exactly that call's card draws no tile; no other open of the
 *  tab is touched. The host decides once, at the turn's end, so a later close
 *  or deletion changes nothing. */
export interface VisualizeGoneOpen {
  tab: string;
  call: string;
}

/** Most turn-end records a session keeps (tab ids are never reused in a run). */
export const MAX_VISUALIZE_GONE_OPENS = 500;

export interface VisualizeSessionState {
  sessionId: string;
  tabs: VisualizeTabView[];
  active: string | null;
  /** A snapshot read only: an agent turn of the session runs and its work is kept back since `heldSince` (ms), as the producer last
   *  said it; the state is what the session shows meanwhile (see `DesktopVisualizeEvent.held`). Absent from older cores, whose
   *  snapshot says nothing of holds. */
  held?: boolean;
  heldSince?: number;
  /** With `held`: the tool call ids of opens made during the held turn(s), so
   *  chat cards hold them even if the turn-start clock lagged a call's start. */
  heldCalls?: string[];
  /** The host's turn-end record of opens with nothing left to show; absent
   *  when there are none (and from older hosts: every card then draws). */
  goneOpens?: VisualizeGoneOpen[];
  /** Everything opened in the session, newest first, closed tabs included;
   *  absent from hosts without the list. */
  history?: VisualizeHistoryItem[];
}

/** What a panel command can answer. `export`: the file written (`path`; a
 *  project-relative path for `project`) or `canceled` from the save dialog;
 *  `openable` = the saved file is a kind the panel can show as a tab. */
export interface VisualizeCommandResult {
  path?: string;
  openable?: boolean;
  canceled?: boolean;
  /** `thumbnail`: the picture of the asked version (a data URL), absent
   *  when it has none; `thumbnailOffline` as in `VisualizeTabView`. */
  thumbnail?: string;
  thumbnailOffline?: true;
}

/** A text pane's source (an HTML file; inline content travels in the tab). */
export interface VisualizePaneText {
  text: string;
  /** The file was longer than the cap; `text` is its start. */
  truncated: boolean;
}

/** Largest source a pane's source view reads, in bytes. */
export const MAX_VISUALIZE_SOURCE_BYTES = 512 * 1024;

/** A zoom gesture seen in a pane's own frame (a page, a PDF), which the panel's
 *  document never receives: Ctrl+wheel, or Ctrl/Cmd + = / − / 0. */
export type VisualizeZoomInput = 'in' | 'out' | 'reset';

/** Main → renderer: a session's visualize tabs changed (`state`), optionally
 *  asking to reveal the panel, or a web URL to hand to the browser panel. A
 *  `zoom` event names no session: with a `point` (the wheel's place in the
 *  window, CSS px) the panel there takes it, without one (a key) the panel
 *  that holds focus. */
export interface DesktopVisualizeEvent {
  sessionId: string;
  state?: VisualizeSessionState;
  /** An agent open or a content update: bring the panel up on `tab` (by the
   *  open policy in visualize-store); hosts before `tab` mean the active tab. */
  reveal?: boolean;
  tab?: string;
  /** A content update of this tab (its file changed): applied in place, it
   *  never activates a tab or reveals the panel; an inactive tab gets an
   *  "updated" mark until it is viewed. Only `reveal` brings anything up. */
  updated?: string;
  /** Sent while an agent turn of the session runs: the host keeps what that
   *  turn opens and changes, and `state` is what the session shows meanwhile,
   *  the result of the last turn that ended (so of the turn before, when it
   *  ends while the next already runs: then with `reveal`). `updated` still
   *  marks its tab. The last running turn's end sends the final state as an
   *  ordinary event. */
  held?: boolean;
  /** With `held`: when the oldest turn not shown yet started (ms). Chat cards
   *  of opens made since then wait for that turn's end. */
  heldSince?: number;
  /** With `held`: tool call ids of opens made during the held turn(s). */
  heldCalls?: string[];
  openUrl?: string;
  /** With `openUrl`: names this request, so the browser tab the pane creates
   *  for it reports back to the agent's open (and no other tab does). */
  openRequestId?: string;
  zoom?: VisualizeZoomInput;
  point?: { x: number; y: number };
}

export type VisualizeExportFormat = 'png' | 'pdf' | 'project' | 'file';

/** Renderer → main: the user picked or closed a visualize tab, or stepped
 *  through its versions: `version` shows kept version `version` (null = back
 *  to live), beside the live files when `compare`; `restore` writes kept
 *  version `version` back to the project files, with the page assets the
 *  user confirmed (`assets`, cwd-relative): any other changed asset refuses. */
export type DesktopVisualizeTabCommand =
  | { sessionId: string; tabId: string; action: 'activate' | 'close' }
  | { sessionId: string; tabId: string; action: 'version'; version: number | null; compare?: boolean }
  | { sessionId: string; tabId: string; action: 'network'; allow: boolean }
  | { sessionId: string; tabId: string; action: 'restore'; version: number; assets?: string[] }
  /** "All visuals": select the open tab of history entry `entry`, or open it
   *  again when closed (like `reopen`, validated in main). `tabId` is unused. */
  | { sessionId: string; tabId: string; action: 'history'; entry: string }
  /** Export the tab's displayed pane `pane`: `png` / `pdf`, or `file` = the
   *  file it shows, unchanged, through the OS save dialog (desktop window
   *  only), `project` = inline content saved to `design/mockups/<slug>/` in
   *  the working directory (never overwrites). */
  | { sessionId: string; tabId: string; action: 'export'; format: VisualizeExportFormat; pane?: number }
  /** An inline pane (displayed index `pane`) finished rendering; `error` when
   *  it failed, carrying the pane's issued `renderId` (the desktop window's
   *  or, on the remote command path, the remote one). */
  | { sessionId: string; tabId: string; action: 'render'; pane: number; renderId: string; error?: string }
  /** The desktop panel's buffered pane frame(s) finished loading or swapping
   *  for `revision`: main can capture the shown tab without scraping the DOM. Null: the panel let go of them. */
  | { sessionId: string; tabId: string; action: 'ready'; revision: number | null }
  /** A paired device's page frame refused a request to the outside network
   *  (its CSP stands in for the desktop's session filter): `url` is the refused
   *  address, `resource` what asked for it (an Electron `resourceType`). It is
   *  listed as the same `blocked-network` page problem as on the desktop. */
  | { sessionId: string; tabId: string; action: 'blocked'; pane: number; url: string; resource: string }
  /** A chat card's picture of kept version `version` (taken when its turn
   *  ended), for a card of an earlier version; changes nothing. */
  | { sessionId: string; tabId: string; action: 'thumbnail'; version: number }
  /** A chat card of a closed tab: open the same file targets again in the
   *  session's working directory (validated like an agent open). */
  | {
      sessionId: string;
      tabId: string;
      action: 'reopen';
      /** Empty when `content` (a closed inline tab's stored content) is given. */
      targets: string[];
      content?: VisualizeInlineContent;
      label?: string;
    };

// ── Paired remote clients ────────────────────────────────────────────────
// A paired phone or PC runs this renderer over the relay. It cannot load the
// host's loopback page server or `mixdog-media:` URLs, so main hands the
// daemon each pane's resolved file (never sent to a client) and the client
// pulls pane bytes over the encrypted RPC lane by tab and pane index.

/** Main → daemon: a pane with the symlink-resolved file it shows. */
export interface VisualizeHostPane {
  kind: VisualizePaneKind;
  label: string;
  target: string;
  /** '' for an `inline` pane, which has no file. */
  path: string;
  inline?: VisualizeInlineContent;
  /** What a remote client is told the target is: the path relative to its
   *  root, or the file name when it has none. Never the raw (possibly
   *  absolute) input. */
  remoteTarget: string;
  /** The folder (resolved) this pane's file and page assets must stay inside:
   *  the cwd, an outside page's own folder, or a kept version's snapshot
   *  folder. Absent for inline panes (and from older hosts: the tab's cwd). */
  root?: string;
  version?: number;
  /** Inline panes: the render id a remote client's report must carry (signed
   *  apart from the desktop window's, see `renderId`). */
  remoteRenderId?: string;
}

export interface VisualizeHostTab {
  id: string;
  label: string;
  /** The label a remote client sees: the agent's label unless it names a
   *  host path, else the panes' remote targets. */
  remoteLabel: string;
  revision: number;
  /** The working directory every pane and page asset must stay inside. */
  cwd: string;
  panes: VisualizeHostPane[];
  missing?: true;
  /** Already project-relative (see `VisualizeProblem`). */
  problems?: VisualizeProblem[];
  networkAllowed?: true;
  /** Path-free already. */
  versions?: VisualizeVersionView[];
  version?: number | null;
  compare?: boolean;
  liveUnkept?: true;
  /** Root-relative names already (see `VisualizeTabView.restoreAssets`). */
  restoreAssets?: string[];
  /** A data URL (path-free). */
  thumbnail?: string;
  thumbnailVersion?: number;
  /** See `VisualizeTabView.thumbnailId`. */
  thumbnailId?: string;
  thumbnailOffline?: true;
  /** Selectors and labels only (path-free). */
  annotations?: VisualizeAnnotation[];
  /** See `VisualizeTabView.turnWork`. */
  turnWork?: true;
}

export interface VisualizeHostState {
  /** A snapshot read: a turn of the session runs, its work kept back since (ms); see `VisualizeSessionState.held`. */
  held?: boolean;
  heldSince?: number;
  heldCalls?: string[];
  sessionId: string;
  tabs: VisualizeHostTab[];
  active: string | null;
  /** Path-free already (labels are the remote-safe ones). */
  history?: VisualizeHistoryItem[];
  goneOpens?: VisualizeGoneOpen[];
}

/** Main → daemon: the same change `DesktopVisualizeEvent` carries, with paths. */
export interface VisualizeHostEvent {
  sessionId: string;
  /** The host's publication number (1, 2, 3 ... over one connection): the core applies it only when it is newer than the latest of that connection. */
  publication?: number;
  state?: VisualizeHostState;
  reveal?: boolean;
  /** With `reveal`: the tab the open or update was for. */
  tab?: string;
  /** See `DesktopVisualizeEvent.updated` / `held` / `heldSince` / `heldCalls`. */
  updated?: string;
  held?: boolean;
  heldSince?: number;
  heldCalls?: string[];
  openUrl?: string;
}

/** The push lane a remote client registers to receive visualize changes. */
export const REMOTE_VISUALIZE_LANE = 'visualize';
/** Page (window) event the visualize store raises whenever a session's panel
 *  comes on or leaves the screen; `detail`: every session whose panel is on
 *  screen. A paired device's shim reports it to the desktop. */
export const VISUALIZE_PANELS_EVENT = 'mixdog:visualize-panels';

/** `visualizePaneFile`: what a remote pane loads (`rel` is relative to the
 *  pane's root; page assets resolve against it). */
export interface VisualizeRemotePaneFile {
  kind: VisualizePaneKind;
  mime: string;
  size: number;
  mtimeMs: number;
  rel: string;
  /** HTML panes: `<live|v<version>>:<sha256 hex of the file's bytes>`, what
   *  a device's page cache is keyed on (absent from older hosts: no cache). */
  contentId?: string;
  /** Image/audio/video panes: a lease the encrypted media lane streams
   *  (absent from older hosts and other kinds). */
  mediaAssetId?: string;
  /** The version the media lane names those bytes by: what a device keeps them under (absent from older hosts: not kept). */
  mediaVersion?: string;
  /** The version of the file as its ranges name it; of an HTML pane asked with `page` that of the file `contentId` was made
   *  of. Absent from older hosts. */
  version?: string;
  /** An image pane asked with `fit`: the size the original is drawn at, with the picture in `data` as the screen fits it,
   *  re-encoded as `fitted` names or (absent) the file's own bytes. No `data` for the version the device holds and for a
   *  picture that is read as it is. */
  width?: number;
  height?: number;
  fitted?: string;
  assets?: boolean;
  /** The page's text (`data`, UTF-8) with every large `data:` body in it replaced by `token`, its index in `parts` and a
   *  `z`. Absent when the device holds the page already (`known`). Asked for its start (`first`), a long text comes to
   *  there and goes on at `next` in the file; the rest is asked for as pieces of the file (`ranges`), which come one after
   *  another in `data` alone. An older host sends it whole, or not at all when it is too long for one answer. */
  page?: { token?: string; parts?: VisualizePagePart[]; next?: number };
  data?: string | Uint8Array;
}

/** A large base64 `data:` body of a page: where it lies in the page's file, its sha-256, and a picture's drawn size. */
export interface VisualizePagePart {
  offset: number;
  length: number;
  id: string;
  width?: number;
  height?: number;
}

/** One file a page names, as `visualizePaneAssets` is asked for it: its bytes too when it has at most `most` of them and
 *  is not the version the device holds (`known`). */
export interface VisualizePaneAssetAsk {
  rel: string;
  most: number;
  known?: string;
}

/** `visualizePaneAssets`' answer: `assets[i]` is the file asked at `i`, or why it is not served; the bytes of the files
 *  that came with it lie in `data` from their `at`. */
export interface VisualizePaneAssets {
  assets: Array<
    | { error: string }
    | {
        error?: undefined;
        mime: string;
        size: number;
        mtimeMs: number;
        version: string;
        width?: number;
        height?: number;
        at?: number;
        /** A picture, sound or video left for later: as of `VisualizeRemotePaneFile`. */
        mediaAssetId?: string;
        mediaVersion?: string;
      }
  >;
  data?: string | Uint8Array;
}

/** One sibling resource of a remote HTML page that could not be delivered. */
export interface VisualizeResourceFailure {
  reference: string;
  reason: string;
}

/** Where a player goes on: at the piece `cursor`, or from the last place before `time` (seconds) it can start at. */
export type PageMediaPlace = { cursor: number } | { time: number };

/** A sound or video of a remote page, played while it comes. */
export interface PageMediaStream {
  /** Type and codecs, as `MediaSource.isTypeSupported` takes them. */
  mime: string;
  duration?: number;
  /** What the player is given before the first piece. */
  init?: Uint8Array;
  /** A piece, the cursor of the one after it (null: it was the last) and the time it ends at (seconds). One without `duration`
   *  is only read in order. */
  segment(at: PageMediaPlace, signal: AbortSignal): Promise<{ bytes: Uint8Array; next: number | null; to?: number }>;
}

/** A file a remote page asks for: all of it, or its first piece and the way to the rest. */
export interface PageFileBytes {
  bytes: Uint8Array;
  mime: string;
  rest?: {
    size: number;
    /** The piece from `offset` on, of the same version of the file. */
    read(offset: number, signal: AbortSignal): Promise<Uint8Array>;
  };
}

/** A pane's file as a paired device reads it to save it. */
export interface VisualizePaneFileRead {
  mime: string;
  size: number;
  version: string;
  /** Its media-lane URL, or ''. */
  laneUrl(): string;
  range(
    offset: number,
    length: number,
    signal?: AbortSignal
  ): Promise<{ data: string | Uint8Array; offset: number; version?: string }>;
}

/** A remote pane ready to draw: a blob or media-lane URL, or a
 *  self-contained page. */
export interface VisualizePaneSource {
  kind: VisualizePaneKind;
  url?: string;
  /** Alone, for a pane asked `asFile` (absent for a page and from older hosts). */
  file?: VisualizePaneFileRead;
  srcdoc?: string;
  /** A page's own path (relative to its root), what its requests resolve against. */
  page?: string;
  /** A page's host content identity (see VisualizeRemotePaneFile). */
  contentId?: string;
  /** Sibling resources that failed during page assembly (never dropped silently). */
  resourceFailures?: VisualizeResourceFailure[];
  /** Serves the page's own `fetch`/XHR of a project file (`reference` as the
   *  page wrote it, resolved against `page`); rejects anything else. */
  fetch?(reference: string): Promise<PageFileBytes>;
  /** A sound or video of the page as its player takes it while it comes; null for one that is read whole (`fetch`). */
  stream?(reference: string): Promise<PageMediaStream | null>;
  /** Builds what a script of the page adds to it by address, with the files that names inside it: the page of a frame (`reference`
   *  with its fragment), a stylesheet, a module script. `failures`: those of its files that could not be read. `signal`
   *  stops once nothing waits for it. */
  build?(
    reference: string,
    as: 'frame' | 'style' | 'module',
    signal: AbortSignal
  ): Promise<{ bytes: Uint8Array; mime: string; failures: readonly VisualizeResourceFailure[] }>;
  /** `srcdoc` is only the start of a long page: the whole of it, once it is here and built. `onFailure` hears of what
   *  fails in that. */
  rest?(onFailure?: (failure: VisualizeResourceFailure) => void): Promise<string>;
  /** The page as its frame shows it by now (null: only its start): what a later load of the same content gives. */
  drawn?(): string | null;
  /** A page whose pictures and sounds load through `fetch` once it is shown: the same page with all of them inside, for a
   *  frame that runs no script. */
  whole?(): Promise<string>;
  /** The file such a picture or sound is, by the reference the page asks for it with. */
  lateName?(reference: string): string | undefined;
  /** No one shows the page any more: ends what is still read or waited for of it, and lets go of what it holds. */
  close?(): void;
}

/** A project's page for the full-window viewer (`localPageSource`): built like a pane's, but `fetch` serves only what
 *  loads late of it, never a file the page asks for itself. */
export interface LocalPageSource
  extends Pick<
    VisualizePaneSource,
    'page' | 'resourceFailures' | 'rest' | 'whole' | 'fetch' | 'stream' | 'lateName' | 'close'
  > {
  html: string;
}

/** Remote PNG/PDF export (`visualizeExport`): the rendered file as a download
 *  source the device's download path redeems, and its file name. */
export interface VisualizeRemoteExport {
  source: { kind: 'export'; sessionId: string; exportId: string };
  name: string;
}

function remoteVisualizeTab(tab: VisualizeHostState['tabs'][number]): VisualizeSessionState['tabs'][number] {
  const problems = (tab.problems ?? []).slice(0, MAX_VISUALIZE_PROBLEMS).map((problem) => ({
    kind: problem.kind,
    message: localizeLoopbackUrls(String(problem.message)),
    source: localizeLoopbackUrls(String(problem.source)),
    line: problem.line,
    count: problem.count,
    pane: problem.pane,
    ...(typeof problem.version === 'number' ? { version: problem.version } : {}),
  }));
  const annotations = visualizeAnnotations(tab.annotations);
  const thumbnail = visualizeThumbnail(tab.thumbnail);
  const thumbnailId = typeof tab.thumbnailId === 'string' ? tab.thumbnailId : '';
  const remoteVersion = (version: NonNullable<typeof tab.versions>[number]) => {
    const turns = version.turns?.length ? { turns: version.turns.map(({ since, end }) => ({ since, end })) } : {};
    return { n: version.n, at: version.at, ...(version.label ? { label: version.label } : {}), ...turns };
  };
  const versionFields = (versions: NonNullable<typeof tab.versions>) => ({
    versions: versions.map(remoteVersion),
    version: tab.version ?? null,
    ...(tab.compare ? { compare: true } : {}),
    ...(tab.liveUnkept ? { liveUnkept: true as const } : {}),
    ...(tab.restoreAssets?.length ? { restoreAssets: tab.restoreAssets.map(String) } : {}),
  });
  return {
    id: tab.id,
    label: tab.remoteLabel,
    revision: tab.revision,
    panes: tab.panes.map((pane) => ({
      kind: pane.kind,
      label: pane.label,
      target: pane.remoteTarget,
      url: '',
      // Inline content has no host file: it travels with the state.
      ...(pane.inline ? { inline: pane.inline } : {}),
      ...(pane.inline && typeof pane.remoteRenderId === 'string' ? { renderId: pane.remoteRenderId } : {}),
      ...(typeof pane.version === 'number' ? { version: pane.version } : {}),
    })),
    ...(tab.missing === true ? { missing: true as const } : {}),
    ...(problems.length ? { problems } : {}),
    // The device's frame drops its no-outside-network CSP only on this flag.
    ...(tab.networkAllowed === true ? { networkAllowed: true as const } : {}),
    ...(tab.versions ? versionFields(tab.versions) : {}),
    ...(thumbnail ? { thumbnail } : {}),
    ...(!thumbnail && thumbnailId ? { thumbnailId } : {}),
    ...((thumbnail || thumbnailId) && Number.isInteger(tab.thumbnailVersion)
      ? { thumbnailVersion: tab.thumbnailVersion }
      : {}),
    ...((thumbnail || thumbnailId) && tab.thumbnailOffline === true ? { thumbnailOffline: true as const } : {}),
    ...(annotations.length ? { annotations } : {}),
    ...(tab.turnWork === true ? { turnWork: true as const } : {}),
  };
}

function remoteHeldFields(state: VisualizeHostState): Partial<VisualizeSessionState> {
  if (state.held !== true) return {};
  return {
    held: true,
    ...(Number.isFinite(state.heldSince) ? { heldSince: state.heldSince } : {}),
    ...(Array.isArray(state.heldCalls) && state.heldCalls.length
      ? { heldCalls: state.heldCalls.map(String).filter(Boolean) }
      : {}),
  };
}

/** The client view of a host state: no host paths (only cwd-relative targets
 *  and file names), and no URL a client could load (remote panes fetch their
 *  bytes by tab id and pane index). */
export function remoteVisualizeState(state: VisualizeHostState): VisualizeSessionState {
  return {
    sessionId: state.sessionId,
    active: state.active,
    ...remoteHeldFields(state),
    ...(Array.isArray(state.goneOpens) && state.goneOpens.length
      ? {
          goneOpens: state.goneOpens
            .slice(-MAX_VISUALIZE_GONE_OPENS)
            .map(({ tab, call }) => ({ tab: String(tab), call: String(call) })),
        }
      : {}),
    ...(Array.isArray(state.history)
      ? {
          history: state.history.slice(0, MAX_VISUALIZE_HISTORY).map((item) => ({
            id: String(item.id),
            label: localizeLoopbackUrls(String(item.label)),
            kind: item.kind,
            versions: item.versions,
            at: item.at,
            open: item.open === true,
          })),
        }
      : {}),
    tabs: state.tabs.map(remoteVisualizeTab),
  };
}

/** A remote export's id names its render (`{tabId, format, pane?}` after this prefix): the core's `export` transfer source draws it
 *  when the device's download is authorized. */
export const VISUALIZE_EXPORT_ID_PREFIX = 'visualize-export:';
