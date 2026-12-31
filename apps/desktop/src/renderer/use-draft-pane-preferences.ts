import { useCallback, useEffect, useRef, useState, type MutableRefObject } from 'react';
import type { DesktopModelSelection, DesktopOrchestrationMode, DesktopWorkflowState } from '../shared/contract';
import { sessionDisplayName } from '../main/ipc-validation';
import type { NavigationSelection } from './navigation';
import type { Snapshot } from './desktop-types';
import { mergeRoutePreference, routePreferenceStore } from './app-route-preference';
import { navigationKey } from './text-format';
import {
  type DraftPanePrefs,
  type ResolvedDraftPrefs,
  bindLiveDraftEntries,
  emptyDraftPanePrefs,
  inheritedModelSelection,
  rememberSnapshotModelSeed,
  resolveDraftPrefs,
  stagedLastNewTaskPrefs,
  writeStoredDraftPanePrefs,
} from './draft-pane-prefs-store';
import { useFocusedDraftRoute } from './use-focused-draft-route';
import { forgetBranchIntent, releaseWorktreeDraft } from './worktree-branch-model';
import {
  focusedDraftKey,
  useHostMainRoute,
  useHydrateDraftPrefs,
  useReresolveDraftProjects,
  useSnapshotDraftModelSelection,
} from './use-draft-pane-prefs-sync';

export {
  type DraftPanePrefs,
  type ResolvedDraftPrefs,
  draftModelSelectionFromSnapshot,
  resolvedStoredProjectPath,
} from './draft-pane-prefs-store';

export function useDraftPanePreferences({
  selection,
  selectionRef,
  snapshot,
  projectCatalogValidated,
  preferredDraftProjectPath,
  effectiveDraftProjectPath,
}: {
  selection: NavigationSelection;
  selectionRef: MutableRefObject<NavigationSelection>;
  snapshot: Snapshot;
  projectCatalogValidated: boolean;
  preferredDraftProjectPath: string;
  effectiveDraftProjectPath(candidate: unknown): string;
}) {
  const [newTaskDeferred, setNewTaskDeferred] = useState(false);
  const focused = useFocusedDraftRoute();
  const {
    paint: paintFocusedDraft,
    setProjectPath: setNewTaskProjectPath,
    setModelSelection: setNewTaskModelSelection,
    setWorkflow: setNewTaskWorkflow,
  } = focused;
  const draftPanePrefs = useRef(new Map<string, DraftPanePrefs>());
  bindLiveDraftEntries(draftPanePrefs.current);
  const [, setDraftPrefsVersion] = useState(0);
  const repaintDrafts = useCallback(() => setDraftPrefsVersion((value) => value + 1), []);
  // The LAST staged model/workflow/project (any draft, persisted): every NEW
  // draft seeds from it (user rule: a new task reuses the last cached
  // settings; each pane then diverges independently).
  const lastNewTaskPrefs = useRef<DraftPanePrefs | null>(null);
  const draftSnapshotModelSeeds = useRef(new Map<string, DesktopModelSelection>());
  const snapshotDraftModelSelection = useSnapshotDraftModelSelection(selection.kind, snapshot);
  const persistDraftPanePrefs = useCallback(() => {
    try {
      writeStoredDraftPanePrefs(draftPanePrefs.current, lastNewTaskPrefs.current);
    } catch {
      /* best-effort */
    }
  }, []);
  const { hostMainRoute, refreshHostMainRoute, fillEmptyLead } = useHostMainRoute({
    selectionRef,
    draftPanePrefs,
    lastNewTaskPrefs,
    setNewTaskModelSelection,
    repaintDrafts,
    persistDraftPanePrefs,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: hostMainRoute is useHostMainRoute's ref, read when called
  const inheritedDraftPrefs = useCallback((): ResolvedDraftPrefs => {
    const last = lastNewTaskPrefs.current;
    return {
      // An explicit empty path means No project and must not fall through to a
      // previous non-empty value. With no saved preference, seed the registry's
      // most recently selected project.
      projectPath: effectiveDraftProjectPath(
        last?.projectPath ?? (focused.projectPathRef.current || preferredDraftProjectPath)
      ),
      // Painted only: what a draft sends is resolvedDraftPrefsFor's.
      modelSelection:
        inheritedModelSelection(hostMainRoute.current, last, snapshotDraftModelSelection) ??
        (hostMainRoute.current === undefined ? focused.modelSelectionRef.current : null),
      workflow: last?.workflow ?? focused.workflowRef.current ?? null,
      orchestrationMode: last?.orchestrationMode ?? null,
    };
  }, [
    effectiveDraftProjectPath,
    focused.modelSelectionRef,
    focused.projectPathRef,
    focused.workflowRef,
    preferredDraftProjectPath,
    snapshotDraftModelSelection,
  ]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: hostMainRoute is useHostMainRoute's ref, read when called
  const resolvedDraftPrefsFor = useCallback(
    (draftKey: string): ResolvedDraftPrefs => {
      rememberSnapshotModelSeed(draftSnapshotModelSeeds.current, draftKey, snapshotDraftModelSelection);
      return resolveDraftPrefs({
        entry: draftKey ? draftPanePrefs.current.get(draftKey) : undefined,
        last: lastNewTaskPrefs.current,
        seed: draftKey ? draftSnapshotModelSeeds.current.get(draftKey) : undefined,
        snapshotDraftModelSelection,
        hostMainRoute: hostMainRoute.current,
        preferredDraftProjectPath,
        effectiveDraftProjectPath,
      });
    },
    [effectiveDraftProjectPath, preferredDraftProjectPath, snapshotDraftModelSelection]
  );
  const rememberDraftPanePrefs = useCallback(
    (patch: Partial<DraftPanePrefs>, seedNextTask = true, draftKey = focusedDraftKey(selectionRef.current)) => {
      if (!draftKey) return;
      // A first-touch entry stays null-valued (inherit live): only the fields
      // the user explicitly stages freeze on this pane.
      const entry = draftPanePrefs.current.get(draftKey) ?? emptyDraftPanePrefs();
      // Refresh insertion order so the persistence cap drops the oldest drafts.
      draftPanePrefs.current.delete(draftKey);
      draftPanePrefs.current.set(draftKey, { ...entry, ...patch });
      if (seedNextTask) lastNewTaskPrefs.current = stagedLastNewTaskPrefs(lastNewTaskPrefs.current, patch);
      persistDraftPanePrefs();
      repaintDrafts();
    },
    [persistDraftPanePrefs, repaintDrafts, selectionRef]
  );
  const draftTitleFor = useCallback(
    (draft: NavigationSelection): string => draftPanePrefs.current.get(focusedDraftKey(draft))?.title ?? '',
    []
  );
  // Drafts whose first prompt is being sent: the user cannot rename them until the send settles.
  const frozenDraftNames = useRef(new Set<string>());
  const setDraftName = useCallback(
    (draftKey: string, name: string) => {
      const entry = draftPanePrefs.current.get(draftKey);
      if ((entry?.title ?? '') === name) return;
      draftPanePrefs.current.set(draftKey, { ...(entry ?? emptyDraftPanePrefs()), title: name || null });
      repaintDrafts();
    },
    [repaintDrafts]
  );
  /** Names the draft before its first prompt; a blank name drops it, and a
   *  name a session title may not have (sessionDisplayName) is refused. The
   *  name lives in memory only (writeStoredDraftPanePrefs leaves it out). */
  const renameDraft = useCallback(
    (draft: NavigationSelection, title: string) => {
      const draftKey = focusedDraftKey(draft);
      if (!draftKey || frozenDraftNames.current.has(draftKey)) return;
      let name = '';
      if (title.trim()) {
        try {
          name = sessionDisplayName(title);
        } catch {
          return;
        }
      }
      setDraftName(draftKey, name);
    },
    [setDraftName]
  );
  /** Drops a draft's name when it went to its task or the tab closed, even mid-send. */
  const forgetDraftName = useCallback(
    (draft: NavigationSelection) => {
      const draftKey = focusedDraftKey(draft);
      if (draftKey) setDraftName(draftKey, '');
    },
    [setDraftName]
  );
  /** Holds a draft's name while its first prompt is sent, and releases it after. */
  const freezeDraftName = useCallback((draft: NavigationSelection, frozen: boolean) => {
    const draftKey = focusedDraftKey(draft);
    if (!draftKey) return;
    if (frozen) frozenDraftNames.current.add(draftKey);
    else frozenDraftNames.current.delete(draftKey);
  }, []);
  /** A draft's name lives only while its tab is open: however a draft tab
   *  left every pane (closed, replaced, promoted), its name goes with it. */
  const retainDraftNames = useCallback(
    (openDrafts: readonly NavigationSelection[]) => {
      const open = new Set(openDrafts.map(focusedDraftKey));
      let changed = false;
      for (const [draftKey, entry] of draftPanePrefs.current) {
        if (!entry.title || open.has(draftKey)) continue;
        draftPanePrefs.current.set(draftKey, { ...entry, title: null });
        changed = true;
      }
      if (changed) repaintDrafts();
    },
    [repaintDrafts]
  );
  // Hydrate BEFORE the focused-draft restore effect below (declaration order).
  useHydrateDraftPrefs({
    draftPanePrefs,
    lastNewTaskPrefs,
    persistDraftPanePrefs,
    repaintDrafts,
  });
  // A stage names its draft when it comes from a pane's own controls (an
  // unfocused pane's pickers); only the focused draft's working
  // values follow it, the others repaint from their entry.
  const stagesFocusedDraft = useCallback(
    (draftKey?: string) => !draftKey || draftKey === focusedDraftKey(selectionRef.current),
    [selectionRef]
  );
  const stageNewTaskProject = useCallback(
    (projectPath: string, draftKey = focusedDraftKey(selectionRef.current)) => {
      const next = String(projectPath || '').trim();
      if (stagesFocusedDraft(draftKey)) {
        setNewTaskProjectPath(next);
        setNewTaskDeferred(true);
      }
      if (next !== resolvedDraftPrefsFor(draftKey).projectPath) forgetBranchIntent(draftKey);
      rememberDraftPanePrefs({ projectPath: next }, true, draftKey);
    },
    [rememberDraftPanePrefs, resolvedDraftPrefsFor, selectionRef, setNewTaskProjectPath, stagesFocusedDraft]
  );
  const stageNewTaskModelSelection = useCallback(
    (selection: DesktopModelSelection, draftKey?: string) => {
      const remembered = routePreferenceStore.remember(selection);
      if (stagesFocusedDraft(draftKey)) setNewTaskModelSelection(remembered);
      rememberDraftPanePrefs({ modelSelection: remembered }, true, draftKey);
      fillEmptyLead(remembered);
    },
    [fillEmptyLead, rememberDraftPanePrefs, setNewTaskModelSelection, stagesFocusedDraft]
  );
  const rememberSessionRouteForNextTask = useCallback(
    (selection: DesktopModelSelection, options?: { modelChoice?: boolean; agentChat?: boolean }) => {
      const cachedModel = lastNewTaskPrefs.current?.modelSelection;
      if (
        options?.modelChoice !== true &&
        (!cachedModel || cachedModel.provider !== selection.provider || cachedModel.model !== selection.model)
      ) {
        // Tuning inside an existing conversation never replaces the next-task model.
        routePreferenceStore.remember(selection);
        return;
      }
      // Same rule as staging: a route change may not materialize an inferred
      // project into the cache (on a phone that value is often not loaded yet).
      const cached = lastNewTaskPrefs.current ?? emptyDraftPanePrefs();
      const modelSelection = mergeRoutePreference(cached.modelSelection, routePreferenceStore.remember(selection));
      lastNewTaskPrefs.current = { ...cached, modelSelection };
      // A successful session route becomes the seed for every draft that has no
      // explicit model of its own; explicitly staged draft panes keep their
      // per-pane entries unchanged.
      const draftKey = focusedDraftKey(selectionRef.current);
      if (!draftKey || !draftPanePrefs.current.get(draftKey)?.modelSelection) setNewTaskModelSelection(modelSelection);
      persistDraftPanePrefs();
      // Inheriting (null-model) draft panes render the cache live: repaint them.
      repaintDrafts();
      // A bot's model is its own, never the Lead's.
      if (options?.modelChoice === true && options.agentChat !== true) fillEmptyLead(modelSelection);
    },
    [fillEmptyLead, persistDraftPanePrefs, repaintDrafts, selectionRef, setNewTaskModelSelection]
  );
  const stageNewTaskWorkflow = useCallback(
    (workflow: DesktopWorkflowState, draftKey?: string) => {
      if (stagesFocusedDraft(draftKey)) setNewTaskWorkflow(workflow);
      rememberDraftPanePrefs({ workflow }, true, draftKey);
    },
    [rememberDraftPanePrefs, setNewTaskWorkflow, stagesFocusedDraft]
  );
  const stageNewTaskOrchestrationMode = useCallback(
    (orchestrationMode: DesktopOrchestrationMode, draftKey?: string) =>
      rememberDraftPanePrefs({ orchestrationMode }, true, draftKey),
    [rememberDraftPanePrefs]
  );
  const clearNewTaskPreferences = useCallback(
    (target?: NavigationSelection) => {
      const current = target?.kind === 'new' ? target : selectionRef.current;
      const focusedOwnsTarget =
        current.kind === 'new' &&
        selectionRef.current.kind === 'new' &&
        navigationKey(selectionRef.current) === navigationKey(current);
      if (!target || focusedOwnsTarget) {
        setNewTaskModelSelection(null);
        setNewTaskWorkflow(null);
      }
      // Retire the draft's entry (materialized into a session, or torn down) —
      // but never write nulls into lastNewTaskPrefs: the just-used settings
      // stay the seed for the NEXT new task (user rule).
      const draftKey = focusedDraftKey(current);
      if (!draftKey) return;
      draftPanePrefs.current.delete(draftKey);
      // The retired draft key may be reused (the "default" draft): a stale
      // engine-derived seed would otherwise resurface in the next task.
      draftSnapshotModelSeeds.current.delete(draftKey);
      releaseWorktreeDraft(draftKey);
      persistDraftPanePrefs();
      repaintDrafts();
    },
    [persistDraftPanePrefs, repaintDrafts, selectionRef, setNewTaskModelSelection, setNewTaskWorkflow]
  );
  const resetNewTaskDraft = useCallback(
    (projectPath: string | null, options: { projectless?: boolean } = {}) => {
      // projectless (Ctrl+Alt+N): this draft alone is "No project"; the next
      // task's seed (lastNewTaskPrefs) keeps the previous project.
      if (options.projectless) {
        setNewTaskProjectPath('');
        setNewTaskDeferred(true);
        rememberDraftPanePrefs({ projectPath: '' }, false);
        paintFocusedDraft(inheritedDraftPrefs(), { projectPath: false });
        return;
      }
      // null: nothing explicit to restore, so the project INHERITS as well —
      // opening New task before the relay catalog lands must not freeze an empty
      // choice into the entry.
      if (projectPath === null) setNewTaskDeferred(true);
      else stageNewTaskProject(projectPath);
      paintFocusedDraft(inheritedDraftPrefs(), { projectPath: projectPath === null });
    },
    [inheritedDraftPrefs, paintFocusedDraft, rememberDraftPanePrefs, setNewTaskProjectPath, stageNewTaskProject]
  );
  // Focused-draft switch: restore THAT draft's staged prefs into the working
  // singletons (or seed a first-seen draft from the inherited values), so
  // Ctrl+N tabs and pane clicks never bleed prefs into each other.
  const activeDraftKey = focusedDraftKey(selection);
  useEffect(() => {
    if (activeDraftKey) refreshHostMainRoute();
  }, [activeDraftKey, refreshHostMainRoute]);
  useEffect(() => {
    if (!activeDraftKey) return;
    // A null model/workflow stays INHERITED: resolution falls through to
    // the stable last-cached settings, so pane focus cannot change the
    // visible route and later session-route changes keep flowing in.
    paintFocusedDraft(resolvedDraftPrefsFor(activeDraftKey));
    if (draftPanePrefs.current.has(activeDraftKey)) return;
    draftPanePrefs.current.set(activeDraftKey, emptyDraftPanePrefs());
    persistDraftPanePrefs();
    repaintDrafts();
  }, [activeDraftKey, paintFocusedDraft, persistDraftPanePrefs, repaintDrafts, resolvedDraftPrefsFor]);
  useReresolveDraftProjects({
    projectCatalogValidated,
    activeDraftKey,
    draftPanePrefs,
    lastNewTaskPrefs,
    effectiveDraftProjectPath,
    resolvedDraftPrefsFor,
    setNewTaskProjectPath,
    persistDraftPanePrefs,
    repaintDrafts,
  });

  return {
    clearNewTaskPreferences,
    draftPanePrefs,
    draftTitleFor,
    inheritedDraftPrefs,
    lastNewTaskPrefs,
    newTaskDeferred,
    newTaskModelSelection: focused.modelSelection,
    newTaskProjectPath: focused.projectPath,
    newTaskWorkflow: focused.workflow,
    newTaskOrchestrationMode: activeDraftKey ? resolvedDraftPrefsFor(activeDraftKey).orchestrationMode : null,
    persistDraftPanePrefs,
    rememberDraftPanePrefs,
    rememberSessionRouteForNextTask,
    renameDraft,
    forgetDraftName,
    freezeDraftName,
    resetNewTaskDraft,
    resolvedDraftPrefsFor,
    retainDraftNames,
    setDraftPrefsVersion,
    setNewTaskDeferred,
    stageNewTaskModelSelection,
    stageNewTaskProject,
    stageNewTaskWorkflow,
    stageNewTaskOrchestrationMode,
  };
}
