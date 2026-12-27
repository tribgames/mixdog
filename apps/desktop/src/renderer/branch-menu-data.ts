import { useCallback, useEffect, useRef, useState } from 'react';

import type { DesktopBranchMenu } from '../shared/contract';
import { registerIdleReclaim } from './idle-reclaim';
import { afterStartupReads } from './startup-reads';
import {
  invokeWorktree,
  noteNewWorktreeSupport,
  readNewTaskDefault,
  useBranchIntent,
  worktreeFailure,
  worktreeFailureText,
} from './worktree-branch-model';

/** A failed eager read retries after this, doubling until it passes the cap. */
const MENU_RETRY_FIRST_MS = 800;
const MENU_RETRY_MAX_MS = 6000;

type MenuRead = { menu: DesktopBranchMenu | null; recovery: boolean };

const lastMenuReads = new Map<string, MenuRead>();

/** A session's read is its project's too: a session moved to another
 *  project (or out of any repository) never shows the old one's menu. */
const menuReadKey = (draft: boolean, projectPath: string, sessionId: string) =>
  draft ? `project\0${projectPath}` : `session\0${sessionId}\0${projectPath}`;

/** Reads of one key share a single round trip: the composer's branch chip and
 *  the island's branch segment both read a session's menu as they mount, and
 *  a phone paid the (large) menu twice over the relay. */
const menuReadsInFlight = new Map<string, Promise<DesktopBranchMenu | null>>();
/** When each key's last read was answered: a host that mounts right after
 *  another host's read adopts that answer instead of asking again. */
const menuReadAnsweredAt = new Map<string, number>();
const MENU_MOUNT_REUSE_MS = 2_000;

/** How many mounted hosts read each key: their reads stand in for a failed read, so idle reclaim keeps them. */
const mountedReadKeys = new Map<string, number>();
registerIdleReclaim(() => {
  for (const key of [...lastMenuReads.keys()]) if (!mountedReadKeys.has(key)) lastMenuReads.delete(key);
  for (const key of [...menuReadAnsweredAt.keys()]) if (!mountedReadKeys.has(key)) menuReadAnsweredAt.delete(key);
});

function useMountedReadKey(readKey: string): void {
  useEffect(() => {
    mountedReadKeys.set(readKey, (mountedReadKeys.get(readKey) ?? 0) + 1);
    return () => {
      const left = (mountedReadKeys.get(readKey) ?? 1) - 1;
      if (left > 0) mountedReadKeys.set(readKey, left);
      else mountedReadKeys.delete(readKey);
    };
  }, [readKey]);
}

function sharedMenuRead(key: string, read: () => Promise<DesktopBranchMenu | null>) {
  const running = menuReadsInFlight.get(key);
  if (running) return running;
  const next = read();
  menuReadsInFlight.set(key, next);
  const settle = () => {
    if (menuReadsInFlight.get(key) === next) menuReadsInFlight.delete(key);
  };
  next.then(() => {
    menuReadAnsweredAt.set(key, Date.now());
    settle();
  }, settle);
  return next;
}

/** For tests: forgets every cached menu read. */
export function clearBranchMenuReads(): void {
  lastMenuReads.clear();
  menuReadsInFlight.clear();
  menuReadAnsweredAt.clear();
}

/** The menu's data: the session's branch menu, or a draft's Project menu,
 *  re-read whenever `refreshKey` changes (only while `eager`; a lazy host
 *  calls `load` itself), plus the recovery state of a vanished worktree and
 *  the menu notice. */
export function useBranchMenuData({
  draft,
  projectPath,
  sessionId,
  intentKey,
  refreshKey,
  eager = true,
}: {
  draft: boolean;
  projectPath: string;
  sessionId: string;
  intentKey: string;
  refreshKey: string;
  eager?: boolean;
}) {
  const readKey = menuReadKey(draft, projectPath, sessionId);
  // A read answered for this key since mount (null menu: it failed); until
  // then the cached read of the key, if any, stands in.
  const [answered, setAnswered] = useState<(MenuRead & { key: string }) | null>(null);
  const shown = answered?.key === readKey ? answered : (lastMenuReads.get(readKey) ?? null);
  const picked = useBranchIntent(intentKey);
  const selected = draft ? picked : undefined;
  const menu =
    shown?.menu && selected
      ? { ...shown.menu, workspace: { ...shown.menu.workspace, branch: selected.branch } }
      : (shown?.menu ?? null);
  const recovery = shown?.recovery ?? false;
  const [notice, setNotice] = useState('');
  const loadId = useRef(0);
  const setRead = useCallback(
    (next: DesktopBranchMenu | null, recovering: boolean) => {
      if (next) lastMenuReads.set(readKey, { menu: next, recovery: recovering });
      setAnswered({ key: readKey, menu: next, recovery: recovering });
    },
    [readKey]
  );

  // A draft has no session: the Project's own menu (real occupancy of the
  // project folder) from the runtime, never a client-side guess.
  const projectMenu = useCallback(async () => {
    const next = await invokeWorktree<DesktopBranchMenu>('getProjectBranchMenu', [{ projectPath }]);
    if (next) noteNewWorktreeSupport(next);
    return next;
  }, [projectPath]);
  /** Resolves false only when the read failed (the caller may retry). */
  const load = useCallback(async (): Promise<boolean> => {
    const id = ++loadId.current;
    try {
      let next: DesktopBranchMenu | null = null;
      if (!draft)
        next = await sharedMenuRead(readKey, () => invokeWorktree<DesktopBranchMenu>('getBranchMenu', [], sessionId));
      else if (projectPath) next = await sharedMenuRead(readKey, projectMenu);
      if (id !== loadId.current) return true;
      setRead(next, next?.workspace.transition.state === 'recovery');
    } catch (reason) {
      if (id !== loadId.current) return true;
      const failure = worktreeFailure(reason);
      // A vanished worktree still offers the project's branches as the way out.
      if (failure.code === 'WORKTREE_MISSING' && projectPath) {
        const next = await projectMenu().catch(() => null);
        // A later load owns the menu, whichever way this fallback ended.
        if (id !== loadId.current) return true;
        setNotice(worktreeFailureText(failure));
        if (!next) {
          // The last good menu stands; the caller retries.
          if (!lastMenuReads.has(readKey)) setRead(null, false);
          return false;
        }
        setRead(next, true);
        return true;
      }
      // The last good read stands; only a key that never had one reports the failure.
      if (!lastMenuReads.has(readKey)) setRead(null, false);
      return false;
    }
    return true;
  }, [draft, projectMenu, projectPath, readKey, sessionId, setRead]);

  useMountedReadKey(readKey);
  useEagerMenuRead({ eager, readKey, refreshKey, load });
  useDefaultWorktreeIntent(draft && Boolean(menu?.workspace.repoCommonDir), intentKey);

  return { menu, recovery, loading: shown === null, notice, setNotice, load };
}

function useEagerMenuRead({
  eager,
  readKey,
  refreshKey,
  load,
}: {
  eager: boolean;
  readKey: string;
  refreshKey: string;
  load: () => Promise<boolean>;
}): void {
  const loadRef = useRef(load);
  loadRef.current = load;
  const readFor = useRef('');
  // biome-ignore lint/correctness/useExhaustiveDependencies: refreshKey is the deliberate re-read trigger
  useEffect(() => {
    if (!eager) return undefined;
    const mountRead = readFor.current !== readKey;
    readFor.current = readKey;
    const answeredAt = menuReadAnsweredAt.get(readKey);
    if (
      mountRead &&
      lastMenuReads.has(readKey) &&
      answeredAt !== undefined &&
      Date.now() - answeredAt < MENU_MOUNT_REUSE_MS
    )
      return undefined;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const attempt = async (delay: number) => {
      const ok = await loadRef.current();
      if (ok || cancelled || delay > MENU_RETRY_MAX_MS) return;
      timer = setTimeout(() => void attempt(delay * 2), delay);
    };
    const cancelStart = afterStartupReads(() => void attempt(MENU_RETRY_FIRST_MS));
    return () => {
      cancelled = true;
      cancelStart();
      clearTimeout(timer);
    };
  }, [eager, readKey, refreshKey]);
}

function useDefaultWorktreeIntent(draftInRepository: boolean, intentKey: string): void {
  useEffect(() => {
    if (draftInRepository)
      readNewTaskDefault(intentKey, () => invokeWorktree<{ newTaskDefault?: string }>('getWorktreeSettings'));
  }, [draftInRepository, intentKey]);
}
