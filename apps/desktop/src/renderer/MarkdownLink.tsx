import {
  createContext,
  isValidElement,
  type ReactNode,
  type SyntheticEvent,
  useCallback,
  useContext,
  useEffect,
  useState,
} from 'react';
import { showErrorToast, showLocalizedErrorToast } from './desktop-toasts';
import { LinkKindIcon } from './link-kind-icon';
import { errorMessageText } from './ErrorNotice';
import { t } from './i18n';
import { observeFileLinkFit } from './markdown-file-link-fit';
import { localPathMentionHref, PATH_LINK_CLASS } from './markdown-plugins';
import {
  decodePath,
  isLocalMarkdownLink,
  isNetworkPath,
  localMarkdownPath,
  projectRelativeFilePath,
} from './markdown-url';
import { cancelEditorPanePrefetch, prefetchEditorPane, scheduleEditorPanePrefetch } from './lazy-widgets';
import { resolveLocalLinkForOpen, verifyLocalLink, type ResolvedLocalLink } from './local-link-resolver';
import { isLocalWebPage, localLinkKind, parseLocalFileLocation } from '../shared/local-files';
import { documentPreviewFormatForPath, editorFileOpener, offersDefaultApp } from '../shared/file-preview';
import {
  ScmContextMenu,
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  type ScmContextMenuItem,
  type ScmContextMenuState,
} from './ScmContextMenu';
import { copyTextToClipboard } from './text-format';
import { openEditorFileExternally } from './editor-external-file';
import { isSshConnectionWindow } from './desktop-connection';
import { downloadAndOpenServerFile, revealFileFromWindow } from './server-transfers';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { browserPageRequestsAvailable } from './browser-page-request';
import { useBrowserSiteFavicon } from './browser-page-identity';
import { openConfirmedFile } from './file-launch-confirmation';
import { refuseOverStoredView } from './stored-view-refusal';
import { isStoredViewShown } from './remote-connection-state';
import { openSandboxedPagePreview, warmPreviewFrame } from './sandboxed-page-preview';
import type { FileDownloadSource } from '../shared/file-downloads';
import { fileDownloadReasonMessage } from './file-download-transfer';
import { fileDownloadBlockedReason, startFileDownload, useFileDownloadSupport } from './file-download-panel';
import { startFolderDownload } from './project-file-download';
import { visualizeKindForPath } from '../shared/visualize';
import { reopenVisualizeTargets } from './visualize-store';
import { openAppItem, openingItems } from './link-open-app-menu';
import { useLinkOpenPress } from './link-open-question';
import { linkOpenTarget } from './link-open-target';
import {
  openWebLink,
  openWebLinkInSystemBrowser,
  pressWebLink,
  reportOpenFailure,
  webLinkMenu,
  webLinkOpensEitherWay,
} from './web-link-open';
import { sessionIdFromLink } from '../shared/session-link';
import { followSessionLink } from './session-link-events';

export { openWebLinkInSystemBrowser, webLinkMenu };

/** Plain text of rendered children: highlighted code and link captions are
 *  hast-derived spans, so a String() cast would not yield their source. */
export function childrenText(node: ReactNode): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(childrenText).join('');
  if (isValidElement(node)) return childrenText((node.props as { children?: ReactNode }).children);
  return '';
}

// The owning conversation supplies its Project, not the globally active pane.
export const MarkdownProjectContext = createContext('');
/** The owning conversation's session ('' for a draft): web pages open in its
 *  browser pane and code blocks run in its terminal. */
export const MarkdownSessionContext = createContext('');
/** Id of the settled assistant row being rendered ('' elsewhere): a paired
 *  device downloads a reply's linked file by naming this row. */
export const MarkdownTranscriptItemContext = createContext('');
/** Project-relative folder of the document being rendered (null for chat):
 *  relative links and images resolve against it instead of the Project root. */
export const MarkdownDocumentDirContext = createContext<string | null>(null);

/** A relative local path re-based onto the document's folder; absolute paths
 *  and chat (no folder) pass through unchanged. */
export function documentRelativePath(directory: string | null, path: string): string {
  if (!directory || directory === '.' || !path) return path;
  const decoded = localMarkdownPath(path);
  if (!decoded || /^[a-z]:\//i.test(decoded) || decoded.startsWith('/')) return path;
  // The authored text stays percent-encoded and the document folder is
  // encoded to match, so the resolver's single decode sees `%23` and `%25`
  // as characters, not as a fragment or an escape.
  const parts = directory
    .replace(/\\/g, '/')
    .split('/')
    .filter((part) => part && part !== '.')
    .map(encodeURIComponent);
  for (const part of path.trim().split(/[?#]/, 1)[0].replace(/\\/g, '/').split('/')) {
    if (!part || part === '.') continue;
    if (part !== '..') {
      parts.push(part);
    } else if (parts.length) {
      parts.pop();
    } else {
      return path;
    }
  }
  return parts.join('/');
}
/** Opens a Project file in Mixdog's editor at a line; the conversation host
 *  supplies it. Binary documents/media never come here — they go to the OS. */
type MarkdownOpenFile = (
  project: string,
  rel: string,
  line?: number,
  accessToken?: string,
  /** Only passed when the link carried `:line:column`. */
  column?: number
) => void;
export const MarkdownOpenFileContext = createContext<MarkdownOpenFile | null>(null);
/** Reveals a folder (inside a Project, or its own tree for one outside every
 *  Project) in the conversation pane's side-dock Files tree; absent where
 *  there is no dock, so folders keep the OS file manager. */
export const MarkdownOpenFolderContext = createContext<((project: string, rel: string) => void) | null>(null);

/** A directory the dock can reveal: a trailing separator names one, an
 *  extension-less name is probed by listing it (a file fails to list). */
async function isProjectFolder(project: string, rel: string, kind: 'folder' | 'file' | 'unknown'): Promise<boolean> {
  if (kind === 'folder') return true;
  if (kind !== 'unknown') return false;
  try {
    await window.mixdogDesktop?.listProjectDir?.(project, rel);
    return true;
  } catch {
    return false;
  }
}

/** An absolute folder as the deepest registered Project containing it plus
 *  its path inside that Project; null when no registered Project owns it (it
 *  then shows as its own tree rooted at the folder). */
async function owningProjectFolder(folder: string): Promise<{ project: string; rel: string } | null> {
  const projects = (await window.mixdogDesktop?.listProjects?.()) || [];
  let owner: { project: string; rel: string } | null = null;
  for (const { path } of projects) {
    const rel = projectRelativeFilePath(path, folder);
    if (rel === null || rel.startsWith('..')) continue;
    if (!owner || path.length > owner.project.length) owner = { project: path, rel };
  }
  return owner;
}

function displayPath(project: string, rel: string, suffix: string): string {
  const separator = project.includes('\\') ? '\\' : '/';
  return `${project.replace(/[\\/]+$/, '')}${separator}${rel.replace(/\//g, separator)}${suffix}`;
}

interface LocalLinkTarget {
  /** False for web URLs, anchors and unsupported schemes. */
  local: boolean;
  /** On a server: nothing looks it up before the user opens it. */
  network: boolean;
  /** True only after an automatic mention's resolved target has been statted. */
  verified: boolean;
  /** True once an automatic mention's verification has failed. */
  missing: boolean;
  /** Why the last verification failed (tooltip of the plain-text fallback). */
  missingReason: string;
  path: string;
  kind: 'folder' | 'file' | 'unknown';
  /** Display name: file name, or `folder/`. */
  name: string;
  /** `:line[:column]` when the link carries one. */
  suffix: string;
  /** Full path for the tooltip; bare names fill it in after `revealTitle`. */
  title?: string;
  /** Hover intent: downloads the editor chunk and fills the tooltip in. */
  revealTitle?: () => void;
  /** The hover ended: a download not yet started does not start. */
  leaveHover?: () => void;
  /** Press intent, for surfaces that never hover: start the editor chunk
   *  before the click so the click itself no longer pays for it. */
  onPointerDown: (event: LinkPress) => void;
  onPointerUp: (event: LinkPress) => void;
  onPointerCancel: () => void;
  /** Mouse hover / keyboard focus on a convertible document link. */
  prefetchDocument?: () => void;
  /** `external` opens it outside: a local web page in the system browser, a folder in the file manager, a file in its
   *  default app (a paired device downloads it). `by`: a press asks before a web page leaves, as main does for a file, and
   *  takes no path on a server to another app; the menu's entry does. */
  open: (external?: boolean, by?: 'press' | 'menu') => Promise<void>;
  /** Whether Mixdog shows it itself. `folder`: what an extension-less name turned out to be (`isFolder`). */
  opensInside: (folder?: boolean) => boolean;
  /** Both Mixdog and an outside program can open it. False for what the OS might run, a path on a server and a name
   *  that does not tell a file from a folder. */
  opensEitherWay: (folder?: boolean) => boolean;
  /** For such a name: whether it is a folder. */
  isFolder?: () => Promise<boolean>;
  /** A local HTML page that opens as a served web page (can go external). */
  webPage: boolean;
  openDefault: () => Promise<void>;
  reveal: () => Promise<void>;
  copyPath: () => Promise<void>;
  /** Not for a folder, offered on remote surfaces: download the host file to this device. */
  download?: () => void;
  /** Not for a file, remote surfaces: the host zips the folder for download. */
  downloadFolder?: () => void;
  /** Why `download` cannot run here (old host, no save sink). */
  downloadBlocked?: string;
}

const DOCUMENT_PREFETCH_WINDOW_MS = 30_000;
const documentPrefetches = new Map<string, number>();

/** True once per (project, path) per window, so hovering back and forth over
 *  one link starts a single conversion. */
function claimDocumentPrefetch(project: string, file: string): boolean {
  const now = Date.now();
  for (const [key, at] of documentPrefetches) {
    if (now - at >= DOCUMENT_PREFETCH_WINDOW_MS) documentPrefetches.delete(key);
  }
  const key = `${project}\0${file}`;
  if (documentPrefetches.has(key)) return false;
  documentPrefetches.set(key, now);
  return true;
}

/** Focus from the keyboard, not from the press of a mouse or finger. */
function focusIsKeyboard(element: Element): boolean {
  try {
    return element.matches(':focus-visible');
  } catch {
    return false;
  }
}

type LinkPress = { pointerType: string; pointerId: number; clientX: number; clientY: number };
const TAP_SLOP_PX = 10;
/** Backoff of a failed mention lookup; the first step outlasts the resolver's 3 s cache of a miss. */
const LINK_VERIFY_RETRY_MS = [3_500, 10_000, 30_000];
/** Automatic mention in every state (pending, missing, verified): one box
 *  rule, so verification never changes how the text wraps. */
const MENTION_CLASS = 'markdown-path-mention';

/** Which press is an open intent. A mouse press is one. A touch or pen press
 *  usually starts a scroll, and evaluating the editor's 4 MB chunk under it
 *  is a ~280 ms long task mid-swipe on a phone, so those count only as a tap:
 *  released where they began (a scroll ends in pointercancel or elsewhere). */
export function createLinkPressIntent() {
  let touch: LinkPress | null = null;
  return {
    /** True when the press itself is the intent. */
    down(event: LinkPress): boolean {
      touch = null;
      if (event.pointerType !== 'touch' && event.pointerType !== 'pen') return true;
      const { pointerType, pointerId, clientX, clientY } = event;
      touch = { pointerType, pointerId, clientX, clientY };
      return false;
    },
    /** True when a touch or pen press ends as a tap. */
    up(event: LinkPress): boolean {
      const start = touch;
      touch = null;
      return Boolean(
        start &&
          start.pointerId === event.pointerId &&
          Math.abs(event.clientX - start.clientX) <= TAP_SLOP_PX &&
          Math.abs(event.clientY - start.clientY) <= TAP_SLOP_PX
      );
    },
    cancel(): void {
      touch = null;
    },
  };
}

function useLinkVerification({
  verify,
  local,
  projectPath,
  path,
  sessionId,
  resolutionKey,
  suffix,
}: {
  verify: boolean;
  local: boolean;
  projectPath: string;
  path: string;
  sessionId: string | undefined;
  resolutionKey: string;
  suffix: string;
}) {
  const [resolved, setResolved] = useState<{ key: string; title: string; target: ResolvedLocalLink | null }>({
    key: '',
    title: '',
    target: null,
  });
  const [verifiedKey, setVerifiedKey] = useState('');
  const [missingKey, setMissingKey] = useState('');
  const [missingReason, setMissingReason] = useState('');
  const [retry, setRetry] = useState({ key: '', attempt: 0 });
  const attempt = retry.key === resolutionKey ? retry.attempt : 0;
  const adoptResolved = (match: ResolvedLocalLink) =>
    setResolved({ key: resolutionKey, title: displayPath(match.project, match.path, suffix), target: match });
  useEffect(() => {
    if (!verify || !local) return;
    // A retry keeps the current (missing) paint until it has an answer.
    if (attempt === 0) {
      setVerifiedKey('');
      setMissingKey('');
    }
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    verifyLocalLink(projectPath, path, sessionId || undefined)
      .then((match) => {
        if (!active) return;
        setResolved({
          key: resolutionKey,
          title: displayPath(match.project, match.path, suffix),
          target: match,
        });
        setMissingKey('');
        setVerifiedKey(resolutionKey);
      })
      // Missing, ambiguous, inaccessible or unverified mentions remain text
      // (the reason is the tooltip) and are looked up again on a backoff.
      .catch((error: unknown) => {
        if (!active) return;
        setMissingReason(errorMessageText(error));
        setMissingKey(resolutionKey);
        const delay = LINK_VERIFY_RETRY_MS[attempt];
        if (delay !== undefined) {
          timer = setTimeout(() => setRetry({ key: resolutionKey, attempt: attempt + 1 }), delay);
        }
      });
    return () => {
      active = false;
      if (timer) clearTimeout(timer);
    };
  }, [verify, local, projectPath, path, resolutionKey, suffix, attempt, sessionId]);
  return {
    resolvedTitle: resolved.key === resolutionKey ? resolved.title : '',
    resolvedTarget: resolved.key === resolutionKey ? resolved.target : null,
    adoptResolved,
    verified: verifiedKey === resolutionKey,
    missing: missingKey === resolutionKey,
    missingReason,
  };
}

function useLocalLinkTarget(target: string, verify = false): LocalLinkTarget {
  const projectPath = useContext(MarkdownProjectContext);
  const sessionId = useContext(MarkdownSessionContext);
  const openFile = useContext(MarkdownOpenFileContext);
  const openFolder = useContext(MarkdownOpenFolderContext);
  const documentDir = useContext(MarkdownDocumentDirContext);
  const itemId = useContext(MarkdownTranscriptItemContext);
  const [press] = useState(createLinkPressIntent);
  const resolutionKey = `${projectPath}\0${documentDir ?? ''}\0${target}`;
  const local = isLocalMarkdownLink(target);
  const authored = parseLocalFileLocation(target);
  const location = local ? { ...authored, path: documentRelativePath(documentDir, authored.path) } : authored;
  const network = local && isNetworkPath(location.path);
  const kind = localLinkKind(location.path);
  const rel = local ? projectRelativeFilePath(projectPath, location.path) : null;
  // Only a relative mention without folders is a bare name; `C:/work/a.docx`
  // at the Project root is already exact.
  const bare = Boolean(
    rel && kind === 'file' && !rel.includes('/') && !/^(?:[a-z]:[\\/]|[\\/]|file:)/i.test(location.path)
  );
  const columnSuffix = location.column ? `:${location.column}` : '';
  const suffix = location.line ? `:${location.line}${columnSuffix}` : '';
  const { resolvedTitle, resolvedTarget, adoptResolved, verified, missing, missingReason } = useLinkVerification({
    verify: verify && !network,
    local,
    projectPath,
    path: location.path,
    sessionId,
    resolutionKey,
    suffix,
  });
  const name =
    (decodePath(location.path)
      .replace(/[\\/]+$/, '')
      .split(/[\\/]/)
      .at(-1) || location.path) + (kind === 'folder' ? '/' : '');
  const title =
    resolvedTitle ||
    (network ? `${location.path}${suffix}` : undefined) ||
    (rel && !bare && projectPath ? displayPath(projectPath, rel, suffix) : undefined);
  const downloadable = local && kind !== 'folder';
  const downloadSupport = useFileDownloadSupport(local && isRemoteHostRenderer());
  const downloadBlocked = fileDownloadBlockedReason(downloadSupport);
  // A paired device downloads the host file (GitHub #40).
  const download = () => {
    let source: FileDownloadSource | null = null;
    if (sessionId && itemId) source = { kind: 'link', sessionId, itemId, href: target };
    else if (sessionId && rel && rel !== '.') source = { kind: 'project', sessionId, relPath: rel };
    else if (sessionId && local && localMarkdownPath(location.path)) {
      source = { kind: 'session', sessionId, path: localMarkdownPath(location.path) };
    }
    if (downloadBlocked || !source) {
      showErrorToast(downloadBlocked || fileDownloadReasonMessage('not-linked'));
      return;
    }
    startFileDownload(source, name);
  };
  // A folder the conversation links downloads as a zip the host builds
  // (size-capped; the host says so when it is too large).
  const downloadFolder = () => {
    if (downloadBlocked) {
      showErrorToast(downloadBlocked);
      return;
    }
    void startFolderDownload(sessionId, location.path, `${name.replace(/\/$/, '')}.zip`);
  };

  const resolveTarget = async (): Promise<ResolvedLocalLink> => {
    const match = await resolveLocalLinkForOpen(resolvedTarget, projectPath, location.path, sessionId || undefined);
    if (match === resolvedTarget) return match;
    adoptResolved(match);
    return match;
  };
  const pageLink = isLocalWebPage(location.path) && !location.line;
  const editorTarget = local && kind === 'file' && editorFileOpener(location.path) === 'editor' && !pageLink;
  const warmEditor = () => {
    if (editorTarget) void prefetchEditorPane().catch(() => {});
  };
  // Hover or keyboard focus on a document link: start its conversion now so
  // the click finds the pages ready. Errors are the click's to report.
  const documentTarget = local && !network && kind === 'file' && Boolean(documentPreviewFormatForPath(location.path));
  const prefetchDocument = documentTarget
    ? () => {
        resolveTarget()
          .then(({ project, path: file, accessToken, directory }) => {
            if (directory || !documentPreviewFormatForPath(file)) return;
            const reader = window.mixdogDesktop?.previewDocumentPages;
            if (!reader || !claimDocumentPrefetch(project, file)) return;
            return reader(project, file, accessToken, { pages: [1] });
          })
          .catch(() => {});
      }
    : undefined;
  // A server window's pages live on the server, out of reach of this PC's
  // loopback page server: they open as source in the editor.
  const serverWindow = isSshConnectionWindow();
  const remoteSurface = isRemoteHostRenderer();
  const webPage =
    local &&
    pageLink &&
    !serverWindow &&
    typeof window !== 'undefined' &&
    !remoteSurface &&
    Boolean(window.mixdogDesktop?.localPageUrl);
  const open: LocalLinkTarget['open'] = async (external, by) => {
    const leaves = Boolean(external) && (!network || by === 'menu');
    if (!leaves) warmEditor();
    const remote = isRemoteHostRenderer();
    try {
      refuseOverStoredView();
      // Nothing on a paired device opens what only the host's OS could:
      // download it instead, without resolving the path first.
      if (remote && kind === 'file' && (leaves || (!pageLink && editorFileOpener(location.path) === 'os'))) {
        download();
        return;
      }
      const { project, path: file, accessToken, directory } = await resolveTarget();
      if (leaves && kind === 'file' && !webPage) {
        await openEditorFileExternally(project, file, accessToken, sessionId, 'link');
        return;
      }
      const previewFile =
        !external &&
        (!remote || pageLink) &&
        !serverWindow &&
        !accessToken &&
        !directory &&
        kind === 'file' &&
        sessionId &&
        window.mixdogDesktop?.visualizeCommand
          ? file
          : null;
      if (previewFile && visualizeKindForPath(previewFile) && (pageLink || !isLocalWebPage(previewFile))) {
        try {
          const absolute = `${project.replace(/\\/g, '/').replace(/\/+$/, '')}/${previewFile}`;
          await reopenVisualizeTargets(sessionId, 'preview', [absolute]);
          return;
        } catch {
          // Fall back to the regular opening.
        }
      }
      const pageUrl = serverWindow ? undefined : window.mixdogDesktop?.localPageUrl;
      const pane = !remote || (Boolean(sessionId) && browserPageRequestsAvailable());
      if (!directory && pageLink && pageUrl && pane) {
        try {
          await openConfirmedFile(async (confirmed) => {
            if (by === 'press' && !confirmed) return { confirmationPath: displayPath(project, file, '') };
            await openWebLink(sessionId, await pageUrl(project, file, accessToken), remote ? false : external);
          });
          return;
        } catch (error) {
          // A host that predates the method keeps the sandboxed overlay below.
          if (!remote || !/unknown method/i.test(errorMessageText(error))) throw error;
        }
      }
      // A paired browser cannot reach the host's loopback server: the page
      // arrives as a self-contained document for a sandboxed frame instead.
      const pageSource = window.mixdogDesktop?.localPageSource;
      if (!directory && pageLink && pageSource) {
        const coolFrame = warmPreviewFrame();
        try {
          openSandboxedPagePreview(await pageSource(project, file, accessToken), file);
        } finally {
          coolFrame();
        }
        return;
      }
      if (openFolder && !accessToken && !leaves) {
        let folder: Awaited<ReturnType<typeof owningProjectFolder>> = null;
        if (directory) {
          folder = (await owningProjectFolder(project)) ?? (remote || serverWindow ? null : { project, rel: '' });
        } else if (await isProjectFolder(project, file, kind)) folder = { project, rel: file };
        if (folder) {
          openFolder(folder.project, folder.rel);
          return;
        }
      }
      // A text file with an extension opens in the editor directly. Documents,
      // folders and extension-less names go through main, which launches the
      // OS app or file manager and hands text files back as 'editor'.
      if (serverWindow && directory) {
        // A server folder outside every project: its own tree in the dock.
        if (!openFolder) throw new Error(t('Local file links can only be opened in the desktop app.'));
        openFolder(project, '');
        return;
      }
      if (serverWindow && kind === 'file' && editorFileOpener(file) === 'os') {
        // This PC's app can open a server file only after an explicit download.
        await downloadAndOpenServerFile(project, file, accessToken);
        return;
      }
      if (directory || kind !== 'file' || editorFileOpener(file) === 'os') {
        const api = window.mixdogDesktop;
        if (!api?.openLocalFileLink) {
          if (!remote) throw new Error(t('Local file links can only be opened in the desktop app.'));
          if (directory) {
            downloadFolder();
            return;
          }
          download();
          return;
        }
        // Main reads the href as a URL path: `report #1.docx` must travel as
        // `report%20%231.docx` or the `#` would start a fragment.
        const href = file.split('/').map(encodeURIComponent).join('/');
        const opened = await openConfirmedFile((confirmedPath) =>
          confirmedPath ? api.openLocalFileLink!(project, href, confirmedPath) : api.openLocalFileLink!(project, href)
        );
        if (opened !== 'editor') return;
      }
      if (!openFile) {
        if (!remote) throw new Error(t('Local file links can only be opened in the desktop app.'));
        download();
        return;
      }
      if (location.line && location.column) openFile(project, file, location.line, accessToken, location.column);
      else if (accessToken) openFile(project, file, location.line, accessToken);
      else openFile(project, file, location.line);
    } catch (error) {
      showErrorToast(t('Unable to open file'), error);
    }
  };
  const isFolder = async (): Promise<boolean> => {
    try {
      const { project, path: file, directory } = await resolveTarget();
      return directory || (await isProjectFolder(project, file, kind));
    } catch {
      // Opening it says why.
      return false;
    }
  };
  const opensInside = (folder = kind === 'folder'): boolean => {
    if (folder) return Boolean(openFolder);
    if (webPage) {
      return (
        linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable() }) === 'pane' ||
        Boolean(sessionId && window.mixdogDesktop?.visualizeCommand)
      );
    }
    // A paired device downloads a file whose name tells no type.
    if (kind === 'unknown') return !remoteSurface;
    return pageLink || editorFileOpener(location.path) === 'editor';
  };
  const opensEitherWay = (folder = kind === 'folder'): boolean => {
    // A document's links go on reading where the document is open.
    if (!local || network || documentDir !== null || !opensInside(folder)) return false;
    // A folder of another machine shows only in Mixdog.
    if (folder) return !remoteSurface && !serverWindow;
    if (webPage) return true;
    // A line of a web page names its source.
    if (kind === 'unknown' || (isLocalWebPage(location.path) && !pageLink)) return false;
    return Boolean(openFile) && offersDefaultApp(location.path);
  };
  const revealTitle = local
    ? () => {
        if (editorTarget) scheduleEditorPanePrefetch();
        if (resolvedTitle || network) return;
        resolveTarget().catch(() => {});
      }
    : undefined;
  const openDefault = async () => {
    try {
      const { project, path: file, accessToken, directory } = await resolveTarget();
      // A server is not asked what a name without an ending is before this.
      if (directory) await open(true, 'menu');
      else await openEditorFileExternally(project, file, accessToken, sessionId);
    } catch (error) {
      showErrorToast(t('Unable to open file'), error);
    }
  };
  const reveal = async () => {
    try {
      const { project, path: file, accessToken } = await resolveTarget();
      // A server window reveals in the conversation's own Files tree.
      if (serverWindow) {
        if (openFolder) openFolder(project, file);
        else await revealFileFromWindow(project, file, accessToken);
        return;
      }
      const api = window.mixdogDesktop;
      if (!api?.revealFile) throw new Error(t('Desktop file access is unavailable.'));
      await api.revealFile(project, file, accessToken);
    } catch (error) {
      showErrorToast(t('Unable to open file'), error);
    }
  };
  const copyPath = async () => {
    try {
      const { project, path: file } = await resolveTarget();
      await copyTextToClipboard(displayPath(project, file, ''));
    } catch (error) {
      showErrorToast(t('Copy failed'), error);
    }
  };
  return {
    openDefault,
    reveal,
    copyPath,
    download: downloadable ? download : undefined,
    downloadFolder: local && kind !== 'file' ? downloadFolder : undefined,
    downloadBlocked,
    webPage,
    local,
    network,
    verified,
    missing,
    missingReason,
    path: authored.path,
    kind,
    name,
    suffix,
    title,
    revealTitle,
    leaveHover: editorTarget ? cancelEditorPanePrefetch : undefined,
    prefetchDocument,
    onPointerDown: (event) => {
      if (press.down(event)) warmEditor();
    },
    onPointerUp: (event) => {
      if (press.up(event)) warmEditor();
    },
    onPointerCancel: press.cancel,
    open,
    opensInside,
    opensEitherWay,
    isFolder: local && !network && kind === 'unknown' ? isFolder : undefined,
  };
}

/** The explorer's file glyph, so a file reads the same in chat as in the
 *  tree; folders get the folder glyph. */
function LocalLinkIcon({ target }: { target: LocalLinkTarget }) {
  return <LinkKindIcon kind={target.kind === 'folder' ? 'folder' : 'file'} name={target.name} />;
}

/** A press on a local link: where the user's choice says when both places can open it, else the one that can. */
function pressLocalLink(
  link: LocalLinkTarget,
  press: ReturnType<typeof useLinkOpenPress>['press'],
  anchor: Element,
  other: boolean
): void {
  const either = () =>
    press({ inside: () => void link.open(), defaultApp: () => void link.open(true, 'press') }, anchor, other);
  // Over a stored view it only says why it cannot open.
  if (isStoredViewShown()) void link.open();
  else if (link.opensEitherWay()) either();
  else if (link.isFolder && link.opensEitherWay(true))
    void link.isFolder().then((folder) => (folder ? either() : link.open()));
  else void link.open(other && (link.network || link.webPage));
}

function localLinkMenuItems(link: LocalLinkTarget, folder: boolean): ScmContextMenuItem[] {
  const remote = isRemoteHostRenderer();
  const downloadItem = (id: string, label: string, onSelect: () => void) => ({
    id,
    label,
    onSelect,
    disabled: Boolean(link.downloadBlocked),
    title: link.downloadBlocked,
  });
  const either = link.opensEitherWay(folder);
  // A paired device's default app gets the file by download; a server's folder shows only in Mixdog.
  const leaves = remote ? either : !(folder && isSshConnectionWindow());
  const outside = remote || folder || link.webPage ? () => link.open(true, 'menu') : link.openDefault;
  return [
    ...openingItems({
      inside: link.opensInside(folder) ? () => void link.open() : undefined,
      defaultApp: leaves ? () => void outside() : undefined,
      either,
      blocked: remote ? link.downloadBlocked : undefined,
    }),
    ...(remote ? [] : [{ id: 'reveal', label: t('Reveal in Explorer'), onSelect: () => void link.reveal() }]),
    ...(remote && !folder && link.download ? [downloadItem('download', t('Download / Share'), link.download)] : []),
    ...(remote && folder && link.downloadFolder
      ? [downloadItem('download-zip', t('Download / Share (zip)'), link.downloadFolder)]
      : []),
    { id: 'copy-path', label: t('Copy path'), onSelect: () => void link.copyPath(), separatorBefore: true },
    ...(either ? [openAppItem()] : []),
  ];
}

/** The right-click menu of a local link; a name that does not tell a file from a folder is looked up first. */
function openLocalLinkMenu(
  link: LocalLinkTarget,
  point: { x: number; y: number },
  show: (menu: ScmContextMenuState) => void
): void {
  const open = (folder: boolean) => show({ label: link.name, ...point, items: localLinkMenuItems(link, folder) });
  if (link.isFolder) void link.isFolder().then(open);
  else open(link.kind === 'folder');
}

const stopPropagation = (event: SyntheticEvent) => event.stopPropagation();

/** A tool-card subject naming a file: opens like a chat link, as its own focusable button whose events never reach a surrounding disclosure. */
export function LocalPathMention({ path, line, children }: { path: string; line?: number; children: ReactNode }) {
  const link = useLocalLinkTarget(line ? `${path}:${line}` : path);
  const { question, press } = useLinkOpenPress();
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  if (!link.local) return <>{children}</>;
  return (
    <>
      {(menu || question) && (
        // biome-ignore lint/a11y/noStaticElementInteractions: the menu is portaled; its events only stop bubbling to the disclosure here.
        <span
          onPointerDown={stopPropagation}
          onKeyDown={stopPropagation}
          onKeyUp={stopPropagation}
          onClick={stopPropagation}
        >
          {menu && <ScmContextMenu state={menu} onClose={() => setMenu(null)} />}
          {question}
        </span>
      )}
      <button
        type="button"
        className="tool-path-link"
        title={link.title}
        onMouseEnter={link.revealTitle}
        onMouseLeave={link.leaveHover}
        onContextMenu={(event) => {
          event.preventDefault();
          event.stopPropagation();
          openLocalLinkMenu(link, pointerMenuPoint(event), setMenu);
        }}
        onPointerDown={(event) => {
          event.stopPropagation();
          link.onPointerDown(event);
        }}
        onPointerUp={link.onPointerUp}
        onPointerCancel={link.onPointerCancel}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (!isContextMenuKey(event)) return;
          event.preventDefault();
          openLocalLinkMenu(link, elementMenuPoint(event.currentTarget), setMenu);
        }}
        onKeyUp={stopPropagation}
        onClick={(event) => {
          event.preventDefault();
          event.stopPropagation();
          pressLocalLink(link, press, event.currentTarget, event.ctrlKey || event.metaKey);
        }}
      >
        <LocalLinkIcon target={link} />
        {children}
      </button>
    </>
  );
}

export function MarkdownLink({
  href,
  children,
  className,
  title,
}: {
  href?: string;
  children?: ReactNode;
  className?: string;
  title?: string;
}) {
  const raw = String(href || '').trim();
  const text = childrenText(children).trim();
  const pendingTarget = !raw ? localPathMentionHref(text) : null;
  const target = /^www\./i.test(raw) ? `https://${raw}` : raw || pendingTarget || '';
  const external = /^https?:\/\//i.test(target);
  const automatic = String(className || '')
    .split(/\s+/)
    .includes(PATH_LINK_CLASS);
  const verify = automatic && typeof window !== 'undefined';
  const link = useLocalLinkTarget(target, verify);
  const sessionId = useContext(MarkdownSessionContext);
  const siteFavicon = useBrowserSiteFavicon(external ? target : undefined);
  const local = link.local;
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const openWebLinkExternal = () => openWebLinkInSystemBrowser(sessionId, target);
  const { question, press } = useLinkOpenPress();
  const pressLocal = (anchor: Element, other = false) => pressLocalLink(link, press, anchor, other);
  const openMenu = (point: { x: number; y: number }) => {
    if (local) openLocalLinkMenu(link, point, setMenu);
    else setMenu(webLinkMenu(sessionId, target, text || target, point));
  };
  const pathLike =
    local &&
    (automatic ||
      Boolean(pendingTarget) ||
      text === raw ||
      text === link.path.replace(/^\.\//, '') ||
      text === link.path);
  const linkClass = pathLike
    ? [...new Set([...String(className || '').split(/\s+/), PATH_LINK_CLASS])].filter(Boolean).join(' ')
    : className;
  // An automatic mention keeps the reply's own text in every state: no icon,
  // no file-name caption. Verification only adds link ink and the click, so
  // resolving one can never change the line's text, width or height.
  const mention = automatic && local;
  // A new caption (a streamed link growing in place) is fitted again: the
  // changed key re-attaches the ref, which measures it.
  const fileCaption = pathLike && !mention ? `${target}\n${text}` : '';
  const fitRef = useCallback(
    (element: HTMLElement | null) => (element && fileCaption ? observeFileLinkFit(element) : undefined),
    [fileCaption]
  );
  let label: ReactNode = children;
  // An icon-button link brings its own glyph; the file icon on top of it
  // drew two icons over each other in the artifact card corner.
  const iconButton = String(className || '')
    .split(/\s+/)
    .includes('icon-button');
  if (mention || iconButton) {
    label = children;
  } else if (pathLike) {
    label = (
      <>
        <LocalLinkIcon target={link} />
        {link.name}
        {link.suffix}
      </>
    );
  } else if (local) {
    label = (
      <>
        <LocalLinkIcon target={link} />
        {children}
      </>
    );
  } else if (external) {
    label = (
      <>
        <LinkKindIcon kind="external" favicon={siteFavicon} />
        {children}
      </>
    );
  }
  const mentionClass = [linkClass, MENTION_CLASS].filter(Boolean).join(' ');
  // A mention still being verified, or whose lookup failed, is plain text:
  // the same children as the verified link, with no ink, underline or click.
  if (verify && mention && !link.verified && !link.network) {
    // A paired phone has no hover for the reason (a secret, a missing file):
    // a tap says it instead.
    const explain =
      link.missingReason && isRemoteHostRenderer() ? () => showLocalizedErrorToast(link.missingReason) : undefined;
    return link.missing ? (
      // biome-ignore lint/a11y/useKeyWithClickEvents lint/a11y/noStaticElementInteractions: the tap only repeats the tooltip for touch surfaces; the text itself is no control.
      <span
        className={`${mentionClass} markdown-path-missing`}
        title={link.missingReason || undefined}
        onClick={explain}
      >
        {children}
      </span>
    ) : (
      <span className={`${mentionClass} markdown-path-pending`} title={title || link.title} aria-disabled="true">
        {children}
      </span>
    );
  }
  // A healed explicit link may preview a path caption, never open its
  // partial destination. Empty/sanitized hrefs remain noninteractive as well.
  if (!raw) {
    return (
      <span
        ref={fitRef}
        className={[linkClass, 'markdown-link-pending'].filter(Boolean).join(' ')}
        title={title || link.title}
        aria-disabled="true"
      >
        {label}
      </span>
    );
  }
  if (!external && !local) {
    // A mail address opens the system mail app; left to the anchor, the click
    // was a renderer navigation the window blocks, so nothing happened.
    const mail = /^mailto:/i.test(target);
    // A session link opens the session here, never through the OS.
    const linkedSession = sessionIdFromLink(target);
    return (
      <a
        href={href}
        className={className}
        title={title}
        onAuxClick={linkedSession ? (event) => event.preventDefault() : undefined}
        onClick={
          linkedSession
            ? (event) => {
                event.preventDefault();
                if (event.button === 0) followSessionLink(linkedSession);
              }
            : mail
              ? (event) => {
                  event.preventDefault();
                  openWebLinkInSystemBrowser(sessionId, target);
                }
              : undefined
        }
      >
        {children}
      </a>
    );
  }
  return (
    <>
      {menu && <ScmContextMenu state={menu} onClose={() => setMenu(null)} />}
      {question}
      <a
        ref={fitRef}
        href={target}
        className={mention ? mentionClass : linkClass}
        title={local ? title || link.title : title}
        onMouseEnter={link.revealTitle}
        onMouseLeave={link.leaveHover}
        onPointerEnter={
          link.prefetchDocument
            ? (event) => {
                if (event.pointerType === 'mouse') link.prefetchDocument?.();
              }
            : undefined
        }
        onFocus={
          link.prefetchDocument
            ? (event) => {
                if (focusIsKeyboard(event.currentTarget)) link.prefetchDocument?.();
              }
            : undefined
        }
        onContextMenu={(event) => {
          event.preventDefault();
          openMenu(pointerMenuPoint(event));
        }}
        onKeyDown={(event) => {
          if (!isContextMenuKey(event)) return;
          event.preventDefault();
          openMenu(elementMenuPoint(event.currentTarget));
        }}
        onPointerDown={local ? link.onPointerDown : undefined}
        onPointerUp={local ? link.onPointerUp : undefined}
        onPointerCancel={local ? link.onPointerCancel : undefined}
        // Windows middle-click autoscroll swallows auxclick unless the press is cancelled.
        onMouseDown={(event) => {
          if (event.button === 1) event.preventDefault();
        }}
        onAuxClick={(event) => {
          // Never a renderer navigation or Electron window; middle click asks
          // for the system browser on web links and local web pages.
          event.preventDefault();
          if (event.button !== 1) return;
          if (local) {
            if (link.webPage) void link.open(true);
          } else openWebLinkExternal();
        }}
        onClick={(event) => {
          const other = event.ctrlKey || event.metaKey;
          if (local) {
            // A local link must never navigate the renderer, including modified clicks.
            event.preventDefault();
            if (event.button === 0) pressLocal(event.currentTarget, other);
            return;
          }
          if (event.button !== undefined && event.button !== 0) return;
          if (event.altKey && !other) return;
          event.preventDefault();
          // Shift-click keeps a remote page in the in-app panel.
          const inside = () => void openWebLink(sessionId, target, false).catch(reportOpenFailure);
          if (event.shiftKey && !other) inside();
          else if (webLinkOpensEitherWay(sessionId, target))
            press({ inside, defaultApp: openWebLinkExternal }, event.currentTarget, other);
          else pressWebLink(sessionId, target, other);
        }}
      >
        {label}
      </a>
    </>
  );
}
