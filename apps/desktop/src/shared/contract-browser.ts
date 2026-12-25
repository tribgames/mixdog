// Embedded/remote browser: imports, credentials, viewport, tabs, frames and controls.

export type DesktopBrowserImportItem = 'passwords' | 'cookies' | 'history';
export type DesktopBrowserImportItemState = 'running' | 'completed' | 'failed';

export interface DesktopBrowserImportProfile {
  id: string;
  name: string;
  accountEmail?: string;
}

/** Why a source cannot hand an item over here; the dialog words it in the UI language. */
export type DesktopBrowserImportUnsupportedReason =
  | 'password-importer-missing'
  | 'credential-encryption-unavailable'
  | 'cookie-importer-missing';

export interface DesktopBrowserImportSource {
  id: string;
  name: string;
  profiles: DesktopBrowserImportProfile[];
  /** The profile Chrome itself was last used with, when it is one of `profiles`. */
  lastUsedProfileId?: string;
  supports: Record<DesktopBrowserImportItem, boolean>;
  supportReasons?: Partial<Record<DesktopBrowserImportItem, DesktopBrowserImportUnsupportedReason>>;
  passwordSupportReason?: DesktopBrowserImportUnsupportedReason;
  /** What may raise an administrator prompt on the PC now. Absent from a host
   *  that predates it. */
  mayPrompt?: Partial<Record<DesktopBrowserImportItem, boolean>>;
}

export interface DesktopBrowserImportRequest {
  jobId: string;
  sourceId: string;
  profileId: string;
  items: DesktopBrowserImportItem[];
  administratorApproved: boolean;
}

export interface DesktopBrowserImportProgress {
  jobId: string;
  item: DesktopBrowserImportItem;
  state: DesktopBrowserImportItemState;
  count?: number;
  /** What the source held and the built-in browser could not store; the rest is in. */
  skipped?: number;
  error?: string;
}

export interface DesktopBrowserImportResult {
  jobId: string;
  counts: Record<DesktopBrowserImportItem, number>;
  skipped?: Partial<Record<DesktopBrowserImportItem, number>>;
  errors: Partial<Record<DesktopBrowserImportItem, string>>;
}

/** The automatic cookie import from Chrome, on by default (설정 › 인증 관리): whether it
 *  is on, for which profile, the saved Chrome key it reuses so no prompt
 *  appears, and how the last run went. */
export interface DesktopCookieAutoImportStatus {
  enabled: boolean;
  profileId: string;
  /** An encrypted Chrome key is saved and still matches Chrome's current one. */
  keySaved: boolean;
  /** False when the OS cannot protect a saved key: none is ever saved. */
  keyStorageAvailable: boolean;
  /** A run is in progress. */
  running: boolean;
  /** Epoch ms of the latest recorded successful import from any profile (manual or
   *  automatic); `lastCount` is that import's count. Absent while no profile is bound. */
  lastImportAt?: number;
  lastCount?: number;
  lastError?: string;
  /** Automatic runs cannot run (no saved key, or the profile was never imported
   *  with one) or stopped: one manual import (one prompt) saves the key. */
  needsManualImport: boolean;
  /** The latest automatic attempt was skipped because Chrome was running, and
   *  nothing was imported since the app started: newer than `lastError`. */
  skippedChromeRunning: boolean;
}

export interface DesktopCookieAutoImportRequest {
  enabled: boolean;
  profileId: string;
}

export interface DesktopBrowserHistoryEntry {
  url: string;
  title: string;
  lastVisitAt: number;
  visitCount: number;
}

export interface DesktopBrowserCredentialSuggestion {
  id: string;
  label: string;
}

export type DesktopVaultLoginSource = 'chat' | 'manual' | 'chrome' | 'csv';

/** A saved login as 설정 › 인증 관리 lists it: never a password or an
 *  authenticator key, only whether one is stored. */
export interface DesktopVaultLogin {
  id: string;
  origin: string;
  username: string;
  hasPassword: boolean;
  hasTotp: boolean;
  source: DesktopVaultLoginSource;
  note: string;
  /** False after the site was signed out here: auto sign-in skips it. */
  autoSignIn: boolean;
}

/** Add (no id) or edit (id) from 설정 › 인증 관리. A blank password keeps the
 *  saved one; a blank authenticator key removes it. Secrets flow in only. */
export interface DesktopVaultLoginInput {
  id?: string;
  origin: string;
  username: string;
  password?: string;
  totpSecret?: string;
  note?: string;
}

/** A remembered "Continue with <provider>" sign-in
 *  (main/browser/linked-sign-in.ts): the site, the host the provider sent it
 *  back to, the provider and the account used — never a token. */
export interface DesktopLinkedSignIn {
  id: string;
  site: string;
  redirectHost: string;
  /** The identity provider's registrable domain (google.com, apple.com, x.com…). */
  provider: string;
  /** The email or @handle signed in as; '' when unknown. */
  identity: string;
  lastUsedAt: number;
}

/** A site the Browser Use profile stays signed in to; no cookie data. */
export interface DesktopBrowserSignedInSite {
  site: string;
  cookies: number;
}

/** The answer that turns a browser sign-in secret card into a takeover of its page, inside the same tool call. */
export const BROWSER_SECRET_SELF_DECISION = { approved: false, response: 'skip', reason: 'self' } as const;

/** One session's open sign-in takeover as this PC's browser sees it. */
export interface DesktopLoginTakeover {
  id: string;
  opened: boolean;
  /** Set while `opened` says only that the page came into view (the user neither opened it from its card nor acted in
   *  it): whether it is in view now. */
  inView?: boolean;
  /** The provider that refused the embedded sign-in (Google). */
  refusedProvider?: string;
  /** The takeover's tab is closed, missing or crashed. */
  tabGone?: boolean;
  /** The site's icon as a data URL, once the browser has read it. */
  favicon?: string;
}

/** `hostState` key of the open sign-in takeovers, mirrored to every client. */
export const LOGIN_TAKEOVER_STATE_KEY = 'loginTakeover';
/** By session id. */
export type DesktopLoginTakeoverState = Record<string, DesktopLoginTakeover>;

/** `browserTakeoverState`: one takeover's page changed. */
export interface DesktopBrowserTakeoverState extends DesktopLoginTakeover {
  sessionId: string;
}

/** How `browserTakeoverOpen` ended. */
export interface DesktopBrowserTakeoverOpenResult {
  status: 'shown' | 'refused' | 'failed';
  tabId?: string;
  provider?: string;
  message?: string;
}

export interface DesktopBrowserCredentialFillResult {
  usernameFilled: boolean;
  passwordFilled: boolean;
  /** page-changed: a login takeover's bound page moved before the fill. */
  reason?: 'no-password-field' | 'password-field-unavailable' | 'page-changed';
}

export interface DesktopBrowserViewportConfig {
  width: number | null;
  height: number | null;
  deviceScaleFactor: number;
  mobile: boolean;
  touch: boolean;
  userAgent: string | null;
}

export interface DesktopBrowserGuestViewportChange {
  sessionId: string;
  webContentsId?: number;
  viewport: { width: number; height: number } | null;
}

/** A paired phone is polling frames of this session's Browser Use guest. */
export interface DesktopBrowserRemoteViewerChange {
  sessionId: string;
  active: boolean;
  /** Present when it changed: a streaming phone drives the page's viewport,
   *  so its size wins over the pane's until it stops. */
  driving?: boolean;
}

/** A session's shown page entered or left element fullscreen (a video's own
 *  button, `requestFullscreen()`): the pane fills the fullscreen window. */
export interface DesktopBrowserFullscreenChange {
  sessionId: string;
  active: boolean;
}

export interface DesktopBrowserOpenRequest {
  sessionId: string;
  /** False creates or retains the surface without opening its session dock. */
  reveal?: boolean;
  /** Hide only: never create or release pages; overrides reveal. */
  hide?: boolean;
  /** A takeover hand-off: the user must act on the page, so the panel opens
   *  even where they closed it. Agent work alone never opens it. */
  handoff?: boolean;
  /** An agent's `open`: the page it showed (session-local id `p…`) and its title. */
  tabId?: string;
  title?: string;
  /** An agent's `open` that failed, and why: nothing is revealed for it. */
  error?: string;
}

export interface DesktopRemoteBrowserFrame {
  frameId: string;
  /** Stable across image updates; changes when the page/document is replaced.
   * Optional for compatibility with remote clients attached to older hosts. */
  documentId?: string;
  url: string;
  title: string;
  loading: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  width: number;
  height: number;
  image?: {
    mimeType: 'image/jpeg' | 'image/png';
    data: string;
  };
}

/** Browser page ids of main-workspace browser tabs. They are user-only pages:
 *  never a conversation id, so agent automation can neither target nor close
 *  them. */
export const MAIN_BROWSER_PAGE_PREFIX = 'main-browser-';

/** A main-workspace browser tab as a paired client lists it: the page id is
 *  the stream/control key, the rest is display metadata. */
export interface DesktopRemoteBrowserTab {
  id: string;
  title: string;
  url: string;
  loading: boolean;
}

/** Local display client. The document token is scoped to the session-owned
 * page, so queued human input cannot land in a replacement document. */
export interface DesktopBrowserTab {
  id: string;
  /** The tab's guest, which keys the pane's per-guest viewport records. */
  webContentsId?: number;
  title: string;
  url: string;
  active: boolean;
  loading: boolean;
  kind: 'page' | 'popup' | 'background';
}

/** What the in-app browser saw of a page: its title, its site icon and a
 *  208×132 screenshot, each as a data URL and each present only once known.
 *  A page never shown still answers its site's icon when the site was. */
export interface DesktopBrowserPageIdentity {
  url: string;
  title?: string;
  favicon?: string;
  thumbnail?: string;
}

/** A capture that lost a race against navigation or a resize owns no pixels for
 * the state that was asked about, and the page it would describe no longer
 * exists. Human browsing causes that race constantly, so the display answers
 * with this marker and asks again for whatever the page shows now, rather than
 * reporting an error for pixels it was always going to re-request. */
export interface DesktopBrowserPageResample {
  resample: true;
}

export interface DesktopBrowserPageFrame extends DesktopRemoteBrowserFrame {
  /** The host shows no page natively any more, this one included: it is a picture from now on. */
  nativeOff?: boolean;
  /** Local-only GPU frame, received separately by the trusted preload. */
  textureId?: string;
  webContentsId: number;
  documentId: string;
  viewportWidth: number;
  viewportHeight: number;
  /** Native surface dimensions, separate from encoded HiDPI pixels. Optional
   * for clients that are still connected to an older desktop host. */
  surfaceWidth?: number;
  surfaceHeight?: number;
  fault?: string;
  tabs?: DesktopBrowserTab[];
  /** The tab the session's agent last drove, and the turn that did; every
   *  pane showing the session follows it unless `paused` (the person picked a
   *  tab of their own during that turn). */
  agentPage?: { tabId: string; turn: number; paused: boolean };
  dialog?: DesktopBrowserPageDialog;
  fileChooser?: { id: string; multiple: boolean };
  list?: DesktopBrowserPageList;
}

/** A page dialog waiting for a person: alert, confirm, prompt, or a leave
 *  confirmation (`beforeunload`, which carries no page text). An
 *  `answer-dialog` names it by `id`. */
export interface DesktopBrowserPageDialog {
  id: string;
  type: string;
  message: string;
  defaultPrompt?: string;
  /** A `permission` dialog names who asks and for what; the pane words it. */
  permission?: {
    /** The origin of the frame asking. */
    origin: string;
    /** The top-level site embedding it, when that is another site. */
    embedder?: string;
    /** What it asks for (`notifications`, `media:video`, `clipboard-read`, ...). */
    keys: string[];
    /** The site exception list is full, so "for this site" cannot be saved. */
    siteListFull?: boolean;
    /** A device chooser (`hid`): the devices a person may pick one of. */
    devices?: Array<{ id: string; name: string }>;
  };
}

/** The choices of an open `<select>`, or of a text field with a `<datalist>`: Chromium draws them outside the page's
 *  picture, so the viewer shows them. A `choose-option` names the list by `id`. */
export interface DesktopBrowserPageList {
  id: string;
  kind: 'select' | 'suggestions';
  /** What is in sight of the element, in CSS pixels of the viewport shown. */
  box: { x: number; y: number; width: number; height: number };
  /** That viewport: the page's whole picture, which the list never leaves. */
  viewport: { width: number; height: number };
  /** The element is written from right to left. */
  rtl?: true;
  options: Array<{
    label: string;
    /** A suggestion's own label, beside the value it gives. */
    detail?: string;
    /** The group that starts with this option. */
    group?: string;
    separator?: true;
    disabled?: true;
  }>;
  /** Index of the selected option, -1 for none. */
  selected: number;
}

export type DesktopBrowserPageAction =
  /** `index` null closes the list without a choice. */
  | { type: 'choose-option'; requestId: string; index: number | null }
  | {
      type: 'answer-dialog';
      requestId: string;
      accept: boolean;
      promptText?: string;
      /** The prompt's default was accepted untouched (it may be longer than
       *  what the card showed and sent). */
      keepDefault?: boolean;
      /** The device picked in a device chooser; required to allow one. */
      deviceId?: string;
      /** A permission prompt answer kept beyond this run: for this site, or
       *  as the default for every site. */
      remember?: 'site' | 'all';
    }
  | { type: 'choose-files'; requestId: string; cancel?: boolean }
  /** `requestId`: the agent's open this tab is for; absent for a user's "+". */
  | { type: 'new-tab'; requestId?: string }
  | { type: 'select-tab'; tabId: string; follow?: 'agent' | 'resume' | 'view' }
  | { type: 'close-tab'; tabId: string }
  | { type: 'navigate'; url: string }
  | { type: 'back' | 'forward' | 'reload' | 'stop' }
  | { type: 'resize'; width: number; height: number }
  | { type: 'zoom'; factor: number }
  | { type: 'text'; text: string }
  | { type: 'key'; key: string }
  | { type: 'composition'; text: string; selectionStart: number; selectionEnd: number }
  | { type: 'composition-end'; text: string }
  | {
      type: 'pointer';
      phase: 'mouseMoved' | 'mousePressed' | 'mouseReleased';
      x: number;
      y: number;
      button: 'none' | 'left' | 'middle' | 'right';
      buttons: number;
      modifiers: number;
      clickCount: number;
    }
  | { type: 'wheel'; x: number; y: number; deltaX: number; deltaY: number };

export type DesktopBrowserPageControl = DesktopBrowserPageAction & { documentId: string };

/** Live view a paired client starts or renews: the largest image, in device
 * pixels, it can display. The desktop never encodes a larger frame. */
export interface DesktopRemoteBrowserStreamOptions {
  maxWidth: number;
  maxHeight: number;
  /** A take-over: fit the page to this viewport (the phone pane's CSS box and
   *  device pixel ratio) once, before the stream's first frame, by viewport
   *  emulation only (no user agent switch, no reload); the fit then stays
   *  locked until the stream ends. Absent (watching): the page keeps its own
   *  geometry. Hosts that predate it ignore it. The take-over lasts for the
   *  subscription: a renewal that omits `fit` keeps it; `fit: null` releases
   *  it explicitly (the page gets its own geometry back once no take-over
   *  holds it), as does the subscription's end. */
  fit?: DesktopRemoteBrowserViewport | null;
}

/** One pushed live frame of a session's visible page. A client receives its
 * next frame only after acknowledging `seq` (or after the ack window lapses),
 * and that frame is always the newest one; superseded frames are dropped. */
export interface DesktopRemoteBrowserStreamFrame extends DesktopRemoteBrowserFrame {
  sessionId: string;
  /** Monotonic within one stream. */
  seq: number;
  documentId: string;
  /** CSS viewport the image depicts; pointer and wheel coordinates use it. */
  viewportWidth: number;
  viewportHeight: number;
  /** The session's tab strip, as the local pane shows it. Present on a host
   *  advertising `browserSessionTabs`. */
  tabs?: DesktopBrowserTab[];
  /** The page dialog the local pane offers; the client answers it with an
   *  `answer-dialog` control for this frame's document. */
  dialog?: DesktopBrowserPageDialog;
  /** The page's open list; the client answers it with a `choose-option` control. */
  list?: DesktopBrowserPageList;
  /** The picture described is of the stream's settled layout: its fit was
   *  decided (a take-over's fit applied, or an explicit resize) and the
   *  capture already runs at it. The service shows a take-over subscriber no
   *  picture before such a frame, so its screen never jumps from the
   *  unfitted page to the fitted one. A take-over phone waits for this
   *  marker (on a host advertising `browserFit`), not for a matching size. */
  fitSettled?: true;
  /** The fit the stream asked for could not be applied (the page refused its
   *  metrics, or the host cannot emulate it): the page keeps its own geometry
   *  and no `fitSettled` frame will come. A waiting take-over stops waiting
   *  and shows the page as when watching; the service sends it pictures
   *  again from this frame on. Present on a host advertising `browserFit`. */
  fitFailed?: true;
  /** What takes the text typed on the page. Absent only from a host that
   *  predates it. */
  focusedField?: DesktopRemoteBrowserFocusedField;
}

/** `id`: a number of the host's own that stays with the field while its
 *  document lives, '' for no field; `secret`: it is a password or one-time code
 *  field right now, or (with no `id`) the host cannot tell; `pending`: the
 *  document has not answered yet. Never its value. */
export interface DesktopRemoteBrowserFocusedField {
  id: string;
  secret: boolean;
  pending?: true;
}

/** Human page input from a paired client: the local pane's own input set and
 * dialog answers, guarded by the document the client was showing when it was
 * produced. `secretField` (typed input only): the focused field a secret was
 * typed for ('' while the host could not tell); the host refuses the input once
 * another field has the focus. */
export type DesktopRemoteBrowserPageInput = Extract<
  DesktopBrowserPageAction,
  { type: 'pointer' | 'wheel' | 'text' | 'key' | 'composition' | 'composition-end' | 'answer-dialog' | 'choose-option' }
> & { documentId: string; secretField?: string };

/** The phone pane's content box in CSS pixels and its device pixel ratio: the
 * viewport a take-over stream (`fit`) or an explicit fit-client resize
 * emulates for the streamed page. */
export interface DesktopRemoteBrowserViewport {
  width: number;
  height: number;
  deviceScaleFactor: number;
}

/** Reply to a `close-tab` control: the session's tabs left once the host finished closing. */
export interface DesktopBrowserTabControlResult {
  remainingTabs: number;
}

export type DesktopRemoteBrowserControl =
  | { type: 'navigate'; url: string }
  | { type: 'back' | 'forward' | 'reload' | 'stop' }
  | ({ type: 'viewport' } & DesktopRemoteBrowserViewport)
  /** Tab chrome of the session's own browser; a host advertising `browserSessionTabs` takes these. */
  | { type: 'new-tab' }
  | { type: 'select-tab' | 'close-tab'; tabId: string }
  | DesktopRemoteBrowserPageInput;
