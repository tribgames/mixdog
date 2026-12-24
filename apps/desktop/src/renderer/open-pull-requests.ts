import { useCallback, useEffect } from 'react';
import type { DesktopPullRequestCategory, DesktopPullRequestEntry } from '../shared/contract';
import { createGitRefreshScheduler, watchGitRefreshEvidence } from './git-refresh-scheduler';
import { RendererLruCache } from './renderer-lru-cache';
import { useSurfaceActive } from './surface-activity';
import { useStoreWhile } from './use-store-while';
import {
  readCachedDockGitState,
  requestDockGitState,
  retainDockGitState,
  subscribeDockGitState,
} from './utility-dock-git-state';

/** The open pull requests of a folder's repository, and how the folder stood when GitHub was last asked for them. */
interface FolderPullRequests {
  /** As the last read that succeeded listed them. */
  rows: readonly DesktopPullRequestEntry[];
  branch: string;
  /** How many commits the remote branch lacks; Infinity while there is no such branch. */
  unpushed: number;
  /** A turn that ended after this may have changed the answer, by itself or through its agents. */
  asOf: number;
}

const MAX_CHARS = 256 * 1024;
const NO_ROWS: readonly DesktopPullRequestEntry[] = [];

const listeners = new Map<string, { heard: Set<() => void>; stop(): void }>();
const folders = new RendererLruCache<string, FolderPullRequests>({
  name: 'open-pull-requests',
  maxEntries: 16,
  maxChars: MAX_CHARS,
  measure: ({ rows, branch }, cwd) => Math.min(MAX_CHARS, cwd.length + branch.length + JSON.stringify(rows).length),
  isPinned: (cwd) => listeners.has(cwd),
});
/** The folders a read is out for; true: they changed since it began, and another follows it. */
const reads = new Map<string, boolean>();

/** Reads the list of `cwd` (`ghPrList`, the Pull Requests view's). A failed read (no `gh`, signed out, offline) leaves the
 *  last list. */
async function readOpenPullRequests(cwd: string): Promise<void> {
  if (reads.has(cwd)) {
    reads.set(cwd, true);
    return;
  }
  do {
    reads.set(cwd, false);
    let categories: readonly DesktopPullRequestCategory[] | undefined;
    try {
      categories = await window.mixdogDesktop?.ghPrList?.(cwd);
    } catch {
      categories = undefined;
    }
    const folder = folders.peek(cwd);
    if (!categories || !folder) continue;
    folders.set(cwd, { ...folder, rows: categories.flatMap((category) => category.prs) });
    for (const listener of [...(listeners.get(cwd)?.heard ?? [])]) listener();
  } while (reads.get(cwd));
  reads.delete(cwd);
}

/** Takes how a shown folder stands, and asks GitHub at the moments its answer can have changed: the folder's first showing,
 *  another branch, commits that reached the remote, a turn that ended since. A read that failed counts as an answer, and every
 *  pane on the folder shares it. */
function noteFolder(cwd: string, branch: string, unpushed: number, turnEndedAt: number): void {
  const held = folders.peek(cwd);
  const due = !held || held.branch !== branch || unpushed < held.unpushed || turnEndedAt > held.asOf;
  if (!due && unpushed === held.unpushed) return;
  folders.set(cwd, {
    rows: held?.rows ?? NO_ROWS,
    branch,
    unpushed,
    asOf: due ? Math.max(Date.now(), turnEndedAt) : held.asOf,
  });
  if (due) void readOpenPullRequests(cwd);
}

function watchStatus(cwd: string): () => void {
  const scheduler = createGitRefreshScheduler(async () => {
    await requestDockGitState(cwd);
  });
  const stops = [watchGitRefreshEvidence(cwd, scheduler), retainDockGitState(cwd)];
  return () => {
    for (const stop of stops) stop();
  };
}

/** Hears of a folder's list, and keeps its status read: once, however many listen. */
function subscribe(cwd: string, listener: () => void): () => void {
  if (!cwd) return () => undefined;
  const folder = listeners.get(cwd) ?? { heard: new Set(), stop: watchStatus(cwd) };
  listeners.set(cwd, folder);
  folder.heard.add(listener);
  return () => {
    folder.heard.delete(listener);
    if (folder.heard.size > 0) return;
    listeners.delete(cwd);
    folder.stop();
  };
}

/** The open pull request of the branch checked out in `cwd`, or null; followed only on screen. `turnEndedAt`: when the
 *  conversation's last turn ended (0: none has). */
export function useBranchPullRequest(cwd: string, turnEndedAt: number): DesktopPullRequestEntry | null {
  const active = useSurfaceActive();
  const status = useStoreWhile(active, subscribeDockGitState, () => readCachedDockGitState(cwd).status);
  const branch = status?.repository && !status.detached && status.remote ? status.branch : '';
  const unpushed = status?.upstream ? status.ahead : Number.POSITIVE_INFINITY;
  const listen = useCallback((listener: () => void) => subscribe(cwd, listener), [cwd]);
  const rows = useStoreWhile(active, listen, () => folders.peek(cwd)?.rows);
  useEffect(() => {
    if (active && branch) noteFolder(cwd, branch, unpushed, turnEndedAt);
  }, [active, cwd, branch, unpushed, turnEndedAt]);
  if (!branch) return null;
  // A fork's own main is no head of the main it sends to.
  return rows?.find((row) => row.headRefName === branch && row.baseRefName !== branch) ?? null;
}
