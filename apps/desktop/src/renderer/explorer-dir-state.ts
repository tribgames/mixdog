import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { DesktopApi, DesktopDirEntry } from '../shared/contract';
import type { ChangedPaths } from '../shared/project-watch-registry';
import { errorMessage } from './editor-pane-session-errors';
import {
  forgetExplorerRootRead,
  loadExplorerRoot,
  peekExplorerRoot,
  peekExplorerRootFailure,
  refreshExplorerRoot,
  retainExplorerRoot,
} from './explorer-root-cache';
import { subscribeProjectFileChanges } from './project-file-changes';
import { startVisibleRefreshCadence } from './visible-refresh-cadence';
import {
  collapseExplorerDirs,
  explorerHasExpandedDirs,
  explorerRefreshTargets,
  explorerRevealStep,
  explorerTouchedDirs,
  explorerVisibleRows,
  patchExplorerDir,
  withChangedExplorerDirEntries,
  withExplorerDirEntries,
  type ExplorerDirs,
  type ExplorerDirState,
  type ExplorerRow,
} from './explorer-tree-model';

// Watcher overflow and hosts without native change delivery still converge
// through this slow safety pass.
const SAFETY_REFRESH_MS = 30_000;

/** The tree as the cached root read shows it (collapsed below the root): the\n *  listing, or the error its newest read failed with. */
function seededExplorerDirs(projectPath: string): ExplorerDirs {
  const entries = projectPath ? peekExplorerRoot(projectPath) : undefined;
  if (entries) return new Map([['', { expanded: true, entries }]]);
  const failure = projectPath ? peekExplorerRootFailure(projectPath) : undefined;
  return failure ? new Map([['', { expanded: true, entries: [], error: errorMessage(failure.reason) }]]) : new Map();
}

/** A failed read keeps the rows the folder has; a folder shown without any says why. */
function withFailedExplorerDirRead(dirs: ExplorerDirs, rel: string, reason: unknown): ExplorerDirs {
  const held = dirs.get(rel);
  if (held?.entries || (rel && !held)) return dirs;
  return patchExplorerDir(dirs, rel, { entries: [], error: errorMessage(reason) });
}

interface ExplorerDirTree {
  dirs: ExplorerDirs;
  /** Every visible row, error rows included (render order). */
  rows: ExplorerRow[];
  /** Rows the keyboard can land on: error rows are not navigable. */
  navRows: ExplorerRow[];
  refreshing: boolean;
  canCollapseAll: boolean;
  patch(rel: string, next: Partial<ExplorerDirState>): void;
  /** Expand a directory and (re)list it, surfacing a listing failure inline. */
  load(rel: string): void;
  /** Row click / Enter: fold, unfold from cache, or list for the first time. */
  toggle(rel: string): void;
  expandDir(rel: string): void;
  /** Silent re-list after a mutation: a directory that is gone stays as it is
   *  until the next interaction collapses it. */
  refreshDir(rel: string): void;
  refreshTree(): Promise<void>;
  collapseAll(): void;
}

export function useExplorerDirs(input: {
  api: DesktopApi | undefined;
  projectPath: string;
  active: boolean;
  readinessKey: string;
  onReadyChange(key: string, ready: boolean): void;
  /** Pane state that cannot outlive the tree it pointed at (selection, inline
   *  edit, clipboard, last mutation error) is cleared with the root listing. */
  onProjectReset(): void;
}): ExplorerDirTree {
  const { api, projectPath, active, readinessKey, onReadyChange } = input;
  const [dirs, setDirs] = useState<ExplorerDirs>(() => seededExplorerDirs(projectPath));
  const [refreshing, setRefreshing] = useState(false);
  /** The newest full refresh: an answer to an older one is dropped. */
  const refreshes = useRef(0);
  // The watcher refresh reads the tree from here: React may run a state
  // updater more than once, so its listings must not be issued from one.
  const dirsRef = useRef(dirs);
  dirsRef.current = dirs;
  // The reset callback is rebuilt every render; keeping it in a ref leaves the
  // project effect keyed to the project/readiness signature alone, so a
  // re-render can never cancel an in-flight root listing.
  const resetPaneState = useRef(input.onProjectReset);
  resetPaneState.current = input.onProjectReset;
  /** The project whose tree this is, and the newest read begun of each of its folders. */
  const shown = useRef({ projectPath, reads: new Map<string, object>() });
  const patch = useCallback(
    (rel: string, next: Partial<ExplorerDirState>) => {
      if (shown.current.projectPath === projectPath) setDirs((current) => patchExplorerDir(current, rel, next));
    },
    [projectPath]
  );
  // A mounted tree holds its project's cached root listing.
  useEffect(() => (projectPath ? retainExplorerRoot(projectPath) : undefined), [projectPath]);
  // The root listing rides the shared cache the next open paints from.
  const listDir = useCallback(
    (rel: string) => (rel ? api?.listProjectDir?.(projectPath, rel) : refreshExplorerRoot(api, projectPath)),
    [api, projectPath]
  );
  /** The one way a folder is listed: `listed` (or `failed`) writes the answer only while no newer read of the folder has
   *  begun and the tree is still this project's. Resolves once the read is over. */
  const readDir = useCallback(
    async (
      rel: string,
      listed: (current: ExplorerDirs, entries: DesktopDirEntry[]) => ExplorerDirs,
      failed = (current: ExplorerDirs, reason: unknown) => withFailedExplorerDirRead(current, rel, reason),
      list: (rel: string) => Promise<DesktopDirEntry[]> | undefined = listDir
    ): Promise<void> => {
      const { projectPath: shownProject, reads } = shown.current;
      if (shownProject !== projectPath) return;
      const read = {};
      reads.set(rel, read);
      const newest = () => shown.current.reads === reads && reads.get(rel) === read;
      try {
        const entries = (await list(rel)) ?? [];
        if (newest()) setDirs((current) => listed(current, entries));
      } catch (reason) {
        if (newest()) setDirs((current) => failed(current, reason));
      }
    },
    [listDir, projectPath]
  );
  const load = useCallback(
    (rel: string) => {
      patch(rel, { expanded: true, error: undefined });
      void readDir(
        rel,
        (current, entries) => patchExplorerDir(current, rel, { entries }),
        (current, reason) => patchExplorerDir(current, rel, { entries: [], error: errorMessage(reason) })
      );
    },
    [patch, readDir]
  );
  const refreshDir = useCallback(
    (rel: string) =>
      void readDir(rel, (current, entries) => patchExplorerDir(current, rel, { entries, error: undefined })),
    [readDir]
  );
  const loadedTreeSignature = useRef('');
  useEffect(() => {
    const signature = `${readinessKey}\u0000${projectPath}`;
    if (!active || loadedTreeSignature.current === signature) return undefined;
    loadedTreeSignature.current = signature;
    let live = true;
    onReadyChange(readinessKey, false);
    // The cached root keeps the tree populated while this activation
    // revalidates it; nothing cached opens empty until the first listing.
    shown.current = { projectPath, reads: new Map() };
    setDirs(seededExplorerDirs(projectPath));
    // The refresh of the tree this one replaces ends with it.
    refreshes.current += 1;
    setRefreshing(false);
    resetPaneState.current();
    if (!projectPath) {
      onReadyChange(readinessKey, true);
      return () => {
        live = false;
      };
    }
    void readDir(
      '',
      // Folders opened on the cached rows stay open: a listing that matches
      // them changes nothing, a changed one replaces only the root level.
      (current, entries) =>
        current.get('')?.entries && !current.get('')?.error
          ? withChangedExplorerDirEntries(current, '', entries)
          : new Map([['', { expanded: true, entries }]]),
      (_current, reason) => new Map([['', { expanded: true, entries: [], error: errorMessage(reason) }]]),
      () => loadExplorerRoot(api, projectPath)
    ).then(() => {
      if (live) onReadyChange(readinessKey, true);
    });
    return () => {
      live = false;
    };
  }, [active, api, onReadyChange, projectPath, readDir, readinessKey]);
  // Agent/external edits arrive through the shared recursive project watcher.
  useEffect(() => {
    if (!active || !projectPath) return undefined;
    let live = true;
    // Changed since they were last listed. A folded one waits here until it is open again, and what changed while
    // nothing watched is not known: every folder listed before now waits for the first batch.
    const touched = new Set(explorerTouchedDirs(dirsRef.current, projectPath, null));
    // The folders whose listing is not answered yet. Each has one at a time, and what is touched meanwhile is its next
    // one; no folder waits for another's, which a share that stopped answering would never end.
    const listing = new Set<string>();
    const relist = async (rel: string) => {
      if (listing.has(rel)) return;
      listing.add(rel);
      while (live && touched.has(rel) && dirsRef.current.get(rel)?.expanded) {
        touched.delete(rel);
        await readDir(rel, (current, entries) => withChangedExplorerDirEntries(current, rel, entries));
      }
      listing.delete(rel);
    };
    const refresh = (changed: ChangedPaths) => {
      for (const rel of explorerTouchedDirs(dirsRef.current, projectPath, changed)) touched.add(rel);
      for (const rel of [...touched]) void relist(rel);
    };
    const unsubscribeProject = subscribeProjectFileChanges(projectPath, refresh);
    // A hidden window owns no safety timer; returning refreshes once.
    const stopSafety = startVisibleRefreshCadence({
      win: window,
      intervalMs: SAFETY_REFRESH_MS,
      refresh: () => refresh(null),
    });
    return () => {
      live = false;
      unsubscribeProject();
      stopSafety();
    };
  }, [active, projectPath, readDir]);
  const refreshTree = useCallback(async () => {
    if (!projectPath) return;
    const mine = ++refreshes.current;
    setRefreshing(true);
    // Asked afresh, whatever is still unanswered: each folder shows as it answers, and one that never does keeps its rows.
    forgetExplorerRootRead(projectPath);
    await Promise.all(
      explorerRefreshTargets(dirs).map((rel) =>
        readDir(rel, (current, entries) => withExplorerDirEntries(current, [{ rel, entries }]))
      )
    );
    if (refreshes.current === mine) setRefreshing(false);
  }, [dirs, projectPath, readDir]);
  const collapseAll = useCallback(() => {
    setDirs((current) => collapseExplorerDirs(current));
  }, []);
  const rows = useMemo(() => explorerVisibleRows(dirs), [dirs]);
  const navRows = useMemo(() => rows.filter((row) => !row.error), [rows]);
  const expandDir = (rel: string) => {
    if (!rel) return;
    const state = dirs.get(rel);
    if (state?.expanded) return;
    if (state?.entries) patch(rel, { expanded: true });
    else load(rel);
  };
  return {
    dirs,
    rows,
    navRows,
    refreshing,
    canCollapseAll: explorerHasExpandedDirs(dirs),
    patch,
    load,
    expandDir,
    toggle: (rel: string) => {
      const state = dirs.get(rel);
      if (state?.expanded) patch(rel, { expanded: false });
      else if (state?.entries) patch(rel, { expanded: true });
      else load(rel);
    },
    refreshDir,
    refreshTree,
    collapseAll,
  };
}

/** Auto-reveal: expands the ancestors of the active editor file step by step;
 *  each load/expand re-runs the effect until the row exists, then `onRevealed`
 *  selects it. Never steals keyboard focus. */
export function useExplorerReveal(input: {
  active: boolean;
  projectPath: string;
  activeFileKey: string;
  revealNonce: number;
  /** The target is a folder: after its ancestors open, it expands too. */
  revealDir: boolean;
  /** True while an inline edit owns the tree (the reveal waits). */
  editing: boolean;
  tree: Pick<ExplorerDirTree, 'dirs' | 'load' | 'patch' | 'expandDir'>;
  onRevealed(rel: string): void;
  scrollToRow(rel: string): void;
}) {
  const { active, projectPath, activeFileKey, revealNonce, revealDir, editing, tree, onRevealed, scrollToRow } = input;
  const { dirs, load, patch, expandDir } = tree;
  const revealTarget = useRef('');
  const latest = useRef({ expandDir, editing, onRevealed, scrollToRow });
  latest.current = { expandDir, editing, onRevealed, scrollToRow };
  // biome-ignore lint/correctness/useExhaustiveDependencies: revealNonce is the deliberate trigger - a repeat reveal of the same file must re-arm the target.
  useEffect(() => {
    if (!active || !projectPath) return;
    const prefix = `file:${projectPath}:`;
    if (!activeFileKey.startsWith(prefix)) return;
    const rel = activeFileKey.slice(prefix.length).replace(/\\/g, '/');
    if (rel) revealTarget.current = rel;
  }, [active, activeFileKey, projectPath, revealNonce]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: activeFileKey and revealNonce re-run the stepwise reveal for a new target.
  useEffect(() => {
    const rel = revealTarget.current;
    if (!rel || !active || latest.current.editing) return;
    // The root listing replaces the whole map when it lands, so a folder
    // reveal waits for it instead of being wiped.
    if (revealDir && !dirs.get('')?.entries) return;
    const step = explorerRevealStep(dirs, rel);
    if (step.kind === 'load') {
      load(step.rel);
      return;
    }
    if (step.kind === 'expand') {
      patch(step.rel, { expanded: true });
      return;
    }
    if (step.kind === 'pending') return;
    // Ready or abandoned: either way this target is done steering the tree.
    revealTarget.current = '';
    if (step.kind === 'blocked') return;
    latest.current.onRevealed(rel);
    if (revealDir) latest.current.expandDir(rel);
    window.requestAnimationFrame(() => latest.current.scrollToRow(rel));
  }, [active, activeFileKey, dirs, load, patch, revealDir, revealNonce]);
}
