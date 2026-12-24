import { useCallback, useEffect, useSyncExternalStore } from 'react';
import type { DesktopPullRequestEntry } from '../shared/contract';
import type { Snapshot } from './desktop-types';
import { useIslandGitStatus } from './IslandGitSegment';
import { RendererLruCache } from './renderer-lru-cache';
import { useSessionLaneSelector } from './session-lane-store';
import { useSurfaceActive } from './surface-activity';

const MAX_CHARS = 256 * 1024;

const listeners = new Map<string, Set<() => void>>();
/** The open pull requests of a folder's repository, as the last read listed them (`ghPrList`, the Pull Requests view's). */
const openPullRequests = new RendererLruCache<string, readonly DesktopPullRequestEntry[]>({
  name: 'open-pull-requests',
  maxEntries: 16,
  maxChars: MAX_CHARS,
  measure: (rows, cwd) => Math.min(MAX_CHARS, cwd.length + JSON.stringify(rows).length),
  isPinned: (cwd) => listeners.has(cwd),
});
const reads = new Map<string, Promise<void>>();

/** Reads the list of `cwd` again, one read at a time. A failed read (no `gh`, signed out, offline) leaves the last list. */
function readOpenPullRequests(cwd: string): Promise<void> {
  const pending = reads.get(cwd);
  if (pending) return pending;
  const read = (async () => {
    const categories = await window.mixdogDesktop?.ghPrList?.(cwd);
    if (!categories) return;
    openPullRequests.set(
      cwd,
      categories.flatMap((category) => category.prs)
    );
    for (const listener of [...(listeners.get(cwd) ?? [])]) listener();
  })()
    .catch(() => undefined)
    .finally(() => reads.delete(cwd));
  reads.set(cwd, read);
  return read;
}

function subscribe(cwd: string, listener: () => void): () => void {
  const held = listeners.get(cwd) ?? new Set();
  listeners.set(cwd, held.add(listener));
  return () => {
    held.delete(listener);
    if (held.size === 0) listeners.delete(cwd);
  };
}

const isBusy = (snapshot: Snapshot | null) => snapshot?.busy === true;

/** The open pull request of the branch checked out in `cwd`, or null. Nothing re-reads it on a clock: the list is read when
 *  the conversation comes on screen, the branch changes, its commits reach the remote, and a turn ends. */
export function useBranchPullRequest(sessionId: string, cwd: string): DesktopPullRequestEntry | null {
  const active = useSurfaceActive();
  const busy = useSessionLaneSelector(sessionId, isBusy);
  const status = useIslandGitStatus(cwd);
  const branch = status?.repository && !status.detached && status.remote ? status.branch : '';
  const pushed = Boolean(status?.upstream) && status?.ahead === 0;
  const listen = useCallback((listener: () => void) => subscribe(cwd, listener), [cwd]);
  const rows = useSyncExternalStore(listen, () => openPullRequests.peek(cwd));
  // biome-ignore lint/correctness/useExhaustiveDependencies: pushed is a trigger: commits that reached the remote can have opened the pull request or started its checks
  useEffect(() => {
    if (!active || !cwd || !branch) return;
    // A turn under way changes the branch as it goes: its end asks.
    if (busy && openPullRequests.peek(cwd)) return;
    void readOpenPullRequests(cwd);
  }, [active, cwd, branch, pushed, busy]);
  if (!branch) return null;
  // A fork's own main is no head of the main it sends to.
  return rows?.find((row) => row.headRefName === branch && row.baseRefName !== branch) ?? null;
}
