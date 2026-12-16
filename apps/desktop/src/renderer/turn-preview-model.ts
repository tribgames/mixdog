import { type VisualizePaneKind, visualizeKindForPath } from '../shared/visualize';
import { carriedFirsts } from './list-carry';
import { linkedLocalPaths } from './markdown-plugins';
import { isAbsolutePath } from './session-diff-model';
import {
  fileIdentity,
  normalizeChangePath,
  splitChangePath,
  type TurnChangesFile,
  turnChangePreviewPath,
} from './turn-changes-model';

/** The thumbnail's top-left mark: a file the turn created. A modified file
 *  has none (its "version N · updated" says it). */
export type TurnPreviewBadge = 'new';

export interface TurnPreviewFile {
  /** Root-relative path, or absolute outside the root (forward slashes). */
  path: string;
  /** What the panel opens: as is when absolute, else under the reply's root. */
  target: string;
  /** The file lies outside the turn's recorded root. */
  outside?: true;
  kind: Exclude<VisualizePaneKind, 'inline'>;
  /** The turn created it. */
  created: boolean;
  /** Current applied/reverted/unknown state: changes only what the tile says and offers, never card kind. */
  state: TurnChangesFile['state'];
  badge: TurnPreviewBadge | null;
}

/** "New" for a file the turn created, else none. */
export function turnPreviewBadge(created: boolean): TurnPreviewBadge | null {
  return created ? 'new' : null;
}

const foldPath = (value: string) => normalizeChangePath(value.replace(/\\/g, '/')).toLowerCase();

/** Whether one of `surfaced` (paths a reply linked or the panel opened,
 *  relative or absolute, a bare name allowed) is this file. Case-insensitive. */
function turnPreviewSurfaced(path: string, surfaced: readonly string[]): boolean {
  const file = foldPath(path);
  const base = splitChangePath(file).base;
  return surfaced.some((entry) => {
    const one = foldPath(entry);
    if (!one) return false;
    if (!one.includes('/')) return one === base;
    return one === file || one.endsWith(`/${file}`) || file.endsWith(`/${one}`);
  });
}

/** The file `path` names: as is when absolute, else under `root`, as the panel opens it. */
function previewTarget(root: string, path: string): string {
  if (isAbsolutePath(path)) return path;
  const base = root.replace(/\\/g, '/').replace(/\/+$/, '');
  return base ? `${base}/${path}` : path;
}

function isOutsideRoot(file: TurnChangesFile, path: string, root: string): boolean {
  if (file.outside === true) return true;
  if (!isAbsolutePath(path)) return false;
  if (!root) return true;
  const base = fileIdentity('', root).replace(/\/+$/, '');
  const resolved = fileIdentity('', path);
  return resolved !== base && !resolved.startsWith(`${base}/`);
}

export function turnPreviewFiles(
  files: readonly TurnChangesFile[],
  root: string,
  opened: readonly string[],
  replyText: string
): TurnPreviewFile[] {
  const taken = new Set(opened.map((target) => fileIdentity(root, target)));
  const surfaced = linkedLocalPaths(replyText);
  const previews: TurnPreviewFile[] = [];
  for (const file of files) {
    // Files changed outside file tools stay in the change list with their "outside file tools" marking,
    // never promoted to an agent-created "New" preview tile.
    if (file.outsideTools) continue;
    // Card kind is independent of applied/reverted state; state only alters what the tile says and offers.
    const path = turnChangePreviewPath(file);
    if (!path) continue;
    const kind = visualizeKindForPath(path);
    if (!kind || !turnPreviewSurfaced(path, surfaced)) continue;
    const target = previewTarget(root, path);
    const identity = fileIdentity(root, path);
    if (taken.has(identity)) continue;
    taken.add(identity);
    const created = file.status === 'A';
    const outside = isOutsideRoot(file, path, root);
    previews.push({
      path,
      target,
      ...(outside ? { outside: true as const } : {}),
      kind,
      created,
      state: file.state,
      badge: turnPreviewBadge(created && file.state === 'applied'),
    });
  }
  return previews;
}

/** The mark of an agent open's tile: from the turn's change of its file. */
export function turnPreviewBadgeFor(
  targets: readonly string[],
  files: readonly TurnChangesFile[],
  root: string
): TurnPreviewBadge | null {
  if (targets.length !== 1) return null;
  const identity = fileIdentity(root, targets[0]);
  const file = files.find((candidate) => fileIdentity(root, candidate.path) === identity);
  return file && !file.outsideTools ? turnPreviewBadge(file.status === 'A' && file.state === 'applied') : null;
}

/** The targets the turn's end opens, in order: every file not undone, the one
 *  to show (the first the turn created, else the first) last, since each open
 *  brings its own tab up. */
export function turnPreviewOpenOrder(previews: readonly TurnPreviewFile[]): string[] {
  const due = previews.filter((preview) => preview.state !== 'reverted');
  const shown = due.find((preview) => preview.created) ?? due[0];
  if (!shown) return [];
  return [...due.filter((preview) => preview !== shown), shown].map((preview) => preview.target);
}

const TURN_PREVIEW_PAGE_SIZE = 6;

/** One page of a card's tiles; `page` is clamped into range. */
export function turnPreviewPage<T>(
  items: readonly T[],
  page: number,
  size: number = TURN_PREVIEW_PAGE_SIZE
): { items: T[]; page: number; pages: number } {
  const pages = Math.max(1, Math.ceil(items.length / size));
  const at = Math.min(Math.max(0, Math.floor(page) || 0), pages - 1);
  return { items: items.slice(at * size, at * size + size), page: at, pages };
}

const liveTurns = new Set<string>();
const pendingOpens = new Set<string>();
const previewKey = (sessionId: string, id: string) => `${sessionId}\0${id}`;

/** Where each turn begins in a list of turn keys, carried on from the list before. */
const turnFirsts = carriedFirsts<string>();

export function runningTurnKeyOf(
  items: readonly { kind?: string; id?: unknown }[],
  turnKeys: readonly string[],
  turnKey: string
): string {
  const first = items[turnFirsts(turnKeys).get(turnKey) ?? -1];
  if (first?.id === undefined || first.id === null) return turnKey;
  return `${first.kind === 'user' ? 'turn' : 'segment'}:${String(first.id)}`;
}

/** The conversation shows turn `turnKey` of `sessionId` running right now. */
export function noteTurnRunning(sessionId: string, turnKey: string): void {
  if (sessionId && turnKey) liveTurns.add(previewKey(sessionId, turnKey));
}

/** Forget every running mark and unopened turn end of `sessionId` (a
 *  reconnect, the transcript replaced or left). */
export function forgetTurnPreviewMarks(sessionId: string): void {
  const prefix = previewKey(sessionId, '');
  for (const set of [liveTurns, pendingOpens]) {
    for (const key of [...set]) if (key.startsWith(prefix)) set.delete(key);
  }
}

/** The trailing card of turn `turnKey`, drawn with its turn stopped: takes
 *  that turn's live mark, so its previews open once its changes are known. */
export function claimTurnPreviewEnd(sessionId: string, turnKey: string, checkpointId: string): void {
  if (!checkpointId || !turnKey || !liveTurns.delete(previewKey(sessionId, turnKey))) return;
  pendingOpens.add(previewKey(sessionId, checkpointId));
}

/** True once for a claimed turn end (its opens are then due). */
export function takeTurnPreviewOpen(sessionId: string, checkpointId: string): boolean {
  return pendingOpens.delete(previewKey(sessionId, checkpointId));
}

export function turnPreviewOpenPending(sessionId: string, checkpointId: string): boolean {
  return pendingOpens.has(previewKey(sessionId, checkpointId));
}

// What a turn's card shows as previews, per session + checkpoint: its
// changed-files card lists none of them (as for the agent's own opens).
const TURN_PREVIEWS_LIMIT = 500;
const NO_TARGETS: readonly string[] = Object.freeze([]);
const shownTargets = new Map<string, readonly string[]>();
const shownListeners = new Set<() => void>();

export function noteTurnPreviewTargets(sessionId: string, checkpointId: string, targets: readonly string[]): void {
  if (!sessionId || !checkpointId) return;
  const key = previewKey(sessionId, checkpointId);
  const known = shownTargets.get(key) ?? NO_TARGETS;
  if (known.length === targets.length && known.every((target, index) => target === targets[index])) return;
  if (targets.length) shownTargets.set(key, [...targets]);
  else shownTargets.delete(key);
  while (shownTargets.size > TURN_PREVIEWS_LIMIT) shownTargets.delete(shownTargets.keys().next().value as string);
  for (const listener of shownListeners) listener();
}

export function turnPreviewTargets(sessionId: string, checkpointId: string): readonly string[] {
  return shownTargets.get(previewKey(sessionId, checkpointId)) ?? NO_TARGETS;
}

export function releaseTurnPreviews(sessionId: string): void {
  forgetTurnPreviewMarks(sessionId);
  const prefix = previewKey(sessionId, '');
  const before = shownTargets.size;
  for (const key of shownTargets.keys()) if (key.startsWith(prefix)) shownTargets.delete(key);
  if (shownTargets.size !== before) for (const listener of shownListeners) listener();
}

export function subscribeTurnPreviews(listener: () => void): () => void {
  shownListeners.add(listener);
  return () => {
    shownListeners.delete(listener);
  };
}

/** Test seam: forget every mark and shown list. */
export function resetTurnPreviews(): void {
  liveTurns.clear();
  pendingOpens.clear();
  shownTargets.clear();
}
