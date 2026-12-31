import { type MutableRefObject, useCallback, useEffect, useMemo, useRef } from 'react';
import type { DesktopModelSelection } from '../shared/contract';
import { ensureAutoEffortLoaded } from './auto-effort-store';
import type { RecordValue, Snapshot } from './desktop-types';
import {
  backfillLeadRoute,
  convertDraftPanePrefs,
  type DraftPanePrefs,
  type ResolvedDraftPrefs,
  draftModelSelectionFromSnapshot,
  followLeadRoute,
  type HostMainRoute,
  inheritedModelSelection,
  readHostMainRoute,
  readStoredDraftPaneEntries,
  readStoredLastNewTaskPrefs,
  reresolveDraftEntries,
  reresolvedLastNewTaskPrefs,
  storedDraftPrefsNeedConversion,
} from './draft-pane-prefs-store';
import type { NavigationSelection } from './navigation';
import { announceSetupChange, subscribeSetupChanges } from './setup-change-refresh';
import { acknowledgeLeadRoute, newestOnly, subscribePresetsPushes } from './sidebar-reference-cache';

type DraftPrefsMap = MutableRefObject<Map<string, DraftPanePrefs>>;
type LastPrefs = MutableRefObject<DraftPanePrefs | null>;

const sameSelection = (a: HostMainRoute, b: HostMainRoute) => JSON.stringify(a) === JSON.stringify(b);

/** The prefs-map key of a focused draft; '' while a session pane owns focus. */
export const focusedDraftKey = (selection: NavigationSelection): string =>
  selection.kind === 'new' ? selection.draftId || 'default' : '';

export function useSnapshotDraftModelSelection(
  selectionKind: NavigationSelection['kind'],
  snapshot: Snapshot
): DesktopModelSelection | null {
  // biome-ignore lint/correctness/useExhaustiveDependencies: lists the snapshot fields the seed reads instead of the snapshot object, whose identity changes on every publication
  return useMemo(
    () =>
      selectionKind === 'new' && !String(snapshot.sessionId || '') ? draftModelSelectionFromSnapshot(snapshot) : null,
    [
      selectionKind,
      snapshot.sessionId,
      snapshot.effort,
      snapshot.fast,
      snapshot.effortAuto,
      snapshot.modelParameters,
      snapshot.model,
      snapshot.provider,
    ]
  );
}

/** The Main (Lead) route the host holds, followed; while it holds none, `fillEmptyLead` offers it the model just picked. */
export function useHostMainRoute({
  selectionRef,
  draftPanePrefs,
  lastNewTaskPrefs,
  setNewTaskModelSelection,
  repaintDrafts,
  persistDraftPanePrefs,
  active = true,
}: {
  selectionRef: MutableRefObject<NavigationSelection>;
  draftPanePrefs: DraftPrefsMap;
  lastNewTaskPrefs: LastPrefs;
  setNewTaskModelSelection(selection: DesktopModelSelection | null): void;
  repaintDrafts(): void;
  /** Absent in a window that stores no prefs of its own. */
  persistDraftPanePrefs?(): void;
  /** Off while the window shows no draft and holds none. */
  active?: boolean;
}) {
  const hostMainRoute = useRef<HostMainRoute>(undefined);
  const newest = useRef<ReturnType<typeof newestOnly> | null>(null);
  newest.current ??= newestOnly();
  const followLead = useCallback(
    (tried: DesktopModelSelection | null | undefined, route: DesktopModelSelection | null) => {
      const next = tried ? followLeadRoute(lastNewTaskPrefs.current, tried, route) : null;
      if (!next) return;
      lastNewTaskPrefs.current = next;
      persistDraftPanePrefs?.();
    },
    [lastNewTaskPrefs, persistDraftPanePrefs]
  );
  const refreshHostMainRoute = useCallback(() => {
    newest
      .current?.(readHostMainRoute(window.mixdogDesktop))
      .then(({ current, value: route }) => {
        if (!current || route === undefined || sameSelection(route, hostMainRoute.current)) return;
        // The cache is what drafts paint until this first answer: it follows the Lead, or every start would paint an
        // older pick first.
        if (hostMainRoute.current === undefined) followLead(lastNewTaskPrefs.current?.modelSelection, route);
        hostMainRoute.current = route;
        const draftKey = focusedDraftKey(selectionRef.current);
        if (draftKey && !draftPanePrefs.current.get(draftKey)?.modelSelection) {
          setNewTaskModelSelection(inheritedModelSelection(route, lastNewTaskPrefs.current, null));
        }
        repaintDrafts();
      })
      .catch(() => {});
  }, [draftPanePrefs, followLead, lastNewTaskPrefs, repaintDrafts, selectionRef, setNewTaskModelSelection]);
  useEffect(() => {
    if (!active) return undefined;
    refreshHostMainRoute();
    const unsubscribe = subscribeSetupChanges(refreshHostMainRoute);
    const unfollow = subscribePresetsPushes(window.mixdogDesktop, refreshHostMainRoute);
    window.addEventListener('focus', refreshHostMainRoute);
    return () => {
      unsubscribe();
      unfollow();
      window.removeEventListener('focus', refreshHostMainRoute);
    };
  }, [active, refreshHostMainRoute]);
  /** Called at a pick. The runtime decides whether the Lead is still empty, so a route this window has not heard of is
   *  kept. A write that fails leaves the Lead to the first message. */
  const fillEmptyLead = useCallback(
    (picked: DesktopModelSelection) => {
      const api = window.mixdogDesktop;
      if (hostMainRoute.current || !api?.setModelRoute) return;
      void backfillLeadRoute({
        picked,
        setModelRoute: (selection) => api.setModelRoute(selection) as unknown as Promise<Snapshot>,
      })
        .then(({ applied, route }) => {
          if (applied && route) {
            acknowledgeLeadRoute(api, route as unknown as RecordValue);
            announceSetupChange('set_route');
            return;
          }
          followLead(picked, route);
          // The answer can arrive after a Lead published since: the inheriting drafts take the Lead through the
          // ordered read, never this answer.
          refreshHostMainRoute();
        })
        .catch(() => {});
    },
    [followLead, refreshHostMainRoute]
  );
  return { hostMainRoute, refreshHostMainRoute, fillEmptyLead };
}

/** Start-up: the persisted drafts and last-used prefs are read back (legacy
 *  keys rewritten at once). */
export function useHydrateDraftPrefs({
  draftPanePrefs,
  lastNewTaskPrefs,
  persistDraftPanePrefs,
  repaintDrafts,
}: {
  draftPanePrefs: DraftPrefsMap;
  lastNewTaskPrefs: LastPrefs;
  persistDraftPanePrefs(): void;
  repaintDrafts(): void;
}): void {
  // biome-ignore lint/correctness/useExhaustiveDependencies: the prefs and route refs are stable
  useEffect(() => {
    // Hydrate BEFORE the focused-draft restore effect (declaration order), so
    // a restored layout's drafts reopen with their saved prefs.
    let cancelled = false;
    try {
      const last = readStoredLastNewTaskPrefs();
      const entries = readStoredDraftPaneEntries();
      // The stored values go into memory in this commit, converted or not: a
      // later effect persists the whole map, and an entry not yet in it is lost.
      if (last.value) lastNewTaskPrefs.current = last.value;
      let changed = false;
      for (const [key, value] of entries.rows) {
        if (draftPanePrefs.current.has(key)) continue;
        draftPanePrefs.current.set(key, value);
        changed = true;
      }
      if (changed) repaintDrafts();
      // Migrated values live in memory only until something is staged: write
      // them under the current keys right away.
      if (last.legacy || entries.legacy) persistDraftPanePrefs();
      if (storedDraftPrefsNeedConversion(last.value, entries.rows)) {
        // The legacy flag is rewritten in place once the old switch is known;
        // until then, and if it never is, the entries keep it as stored.
        void ensureAutoEffortLoaded()
          .then((master) => {
            if (cancelled || !master) return;
            const legacySwitchOn = master.enabled === true;
            if (lastNewTaskPrefs.current) {
              lastNewTaskPrefs.current =
                convertDraftPanePrefs(lastNewTaskPrefs.current, legacySwitchOn) ?? lastNewTaskPrefs.current;
            }
            for (const [key, value] of draftPanePrefs.current) {
              draftPanePrefs.current.set(key, convertDraftPanePrefs(value, legacySwitchOn) ?? value);
            }
            repaintDrafts();
            persistDraftPanePrefs();
          })
          .catch(() => {});
      }
    } catch {
      /* best-effort */
    }
    return () => {
      cancelled = true;
    };
  }, [persistDraftPanePrefs, repaintDrafts]);
}

/** Once the project catalog is validated, every draft's (and the last-used)
 *  project resolves against it again, and the focused draft repaints its own. */
export function useReresolveDraftProjects({
  projectCatalogValidated,
  activeDraftKey,
  draftPanePrefs,
  lastNewTaskPrefs,
  effectiveDraftProjectPath,
  resolvedDraftPrefsFor,
  setNewTaskProjectPath,
  persistDraftPanePrefs,
  repaintDrafts,
}: {
  projectCatalogValidated: boolean;
  activeDraftKey: string;
  draftPanePrefs: DraftPrefsMap;
  lastNewTaskPrefs: LastPrefs;
  effectiveDraftProjectPath(candidate: unknown): string;
  resolvedDraftPrefsFor(draftKey: string): ResolvedDraftPrefs;
  setNewTaskProjectPath(projectPath: string): void;
  persistDraftPanePrefs(): void;
  repaintDrafts(): void;
}): void {
  // biome-ignore lint/correctness/useExhaustiveDependencies: the prefs refs are stable
  useEffect(() => {
    if (!projectCatalogValidated) return;
    let changed = reresolveDraftEntries(draftPanePrefs.current, effectiveDraftProjectPath);
    const last = reresolvedLastNewTaskPrefs(lastNewTaskPrefs.current, effectiveDraftProjectPath);
    if (last !== lastNewTaskPrefs.current) {
      lastNewTaskPrefs.current = last;
      changed = true;
    }
    if (activeDraftKey) setNewTaskProjectPath(resolvedDraftPrefsFor(activeDraftKey).projectPath);
    if (!changed) return;
    persistDraftPanePrefs();
    repaintDrafts();
  }, [
    activeDraftKey,
    effectiveDraftProjectPath,
    persistDraftPanePrefs,
    projectCatalogValidated,
    repaintDrafts,
    resolvedDraftPrefsFor,
    setNewTaskProjectPath,
  ]);
}
