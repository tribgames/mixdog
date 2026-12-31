// A new task in the window of the conversation it was cleared from: what it starts with, and its first message, which makes
// the session the window goes on with. The main window keeps what every draft starts with (`stage-draft`).
import { useCallback, useReducer, useRef } from 'react';

import type { DesktopModelSelection, DesktopPromptContent, DesktopSubmitOptions } from '../../shared/contract';
import type { SeparateMessage, SeparatePart } from '../../shared/separate-window';
import { routePreferenceStore } from '../app-route-preference';
import {
  clearedSessionDraftPrefs,
  type DraftPanePrefs,
  emptyDraftPanePrefs,
  readStoredDraftPaneEntries,
  readStoredLastNewTaskPrefs,
  resolveDraftPrefs,
  type ResolvedDraftPrefs,
  stagedLastNewTaskPrefs,
} from '../draft-pane-prefs-store';
import type { NavigationSelection } from '../nav-types';
import type { PaneLeaf } from '../pane-layout';
import { defaultSessionLaneStore, seedCreatedSessionLane } from '../session-lane-store';
import { newDraftSelection } from '../text-format';
import type { useAppProjectCatalog } from '../use-app-project-catalog';
import { useAppSubmitRouting } from '../use-app-submit-routing';
import { focusedDraftKey, useHostMainRoute } from '../use-draft-pane-prefs-sync';
import { useStableEvent } from '../use-stable-event';
import { forgetBranchIntent, releaseWorktreeDraft } from '../worktree-branch-model';
import { collectArrivedPanels } from './arrived-panels';
import { askMainWindow } from './conversation-requests';
import { draftOwner } from './draft-part';
import type { SeparateSurfaceProps } from './surface';

type ConversationPart = Extract<SeparatePart, { kind: 'conversation' }>;
type Catalog = Pick<ReturnType<typeof useAppProjectCatalog>, 'preferredDraftProjectPath' | 'effectiveDraftProjectPath'>;

const noop = (): void => undefined;

export function useWindowDraft({
  selection,
  leaf,
  catalog: { preferredDraftProjectPath, effectiveDraftProjectPath },
  stageCreatedSession,
  tell,
  onGoOn,
}: {
  selection: NavigationSelection;
  leaf: PaneLeaf;
  catalog: Catalog;
  stageCreatedSession: Parameters<typeof useAppSubmitRouting>[0]['stageCreatedSession'];
  tell(message: SeparateMessage): void;
  onGoOn: SeparateSurfaceProps<ConversationPart>['onGoOn'];
}) {
  const draftId = focusedDraftKey(selection);
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  const entries = useRef(new Map<string, DraftPanePrefs>());
  const last = useRef<DraftPanePrefs | null>(null);
  const [, repaint] = useReducer((times: number) => times + 1, 0);
  /** The choices of `id`, with the last ones made for a new task, as the main window has stored them. */
  const entryOf = (id: string): DraftPanePrefs => {
    const known = entries.current.get(id);
    if (known) return known;
    let stored: DraftPanePrefs | undefined;
    try {
      last.current = readStoredLastNewTaskPrefs().value;
      stored = readStoredDraftPaneEntries().rows.find(([key]) => key === id)?.[1];
    } catch {
      // It starts as a new task without any stored choice.
    }
    const entry = stored ?? emptyDraftPanePrefs();
    entries.current.set(id, entry);
    return entry;
  };
  const { hostMainRoute, fillEmptyLead } = useHostMainRoute({
    selectionRef,
    draftPanePrefs: entries,
    lastNewTaskPrefs: last,
    setNewTaskModelSelection: noop,
    repaintDrafts: repaint,
    active: draftId !== '',
  });
  const prefsOf = (id: string): ResolvedDraftPrefs =>
    resolveDraftPrefs({
      entry: entryOf(id),
      last: last.current,
      seed: undefined,
      snapshotDraftModelSelection: null,
      hostMainRoute: hostMainRoute.current,
      preferredDraftProjectPath,
      effectiveDraftProjectPath,
    });
  const stage = useStableEvent((prefs: Partial<DraftPanePrefs>, id: string = draftId): void => {
    if (!id) return;
    if (prefs.projectPath != null && prefs.projectPath !== prefsOf(id).projectPath) forgetBranchIntent(id);
    entries.current.set(id, { ...entryOf(id), ...prefs });
    last.current = stagedLastNewTaskPrefs(last.current, prefs);
    askMainWindow(tell, 'stage-draft', { draftId: id, prefs });
    repaint();
  });
  /** The window goes on with a new task in place of the session (/clear). */
  const clear = useStableEvent((sessionId: string) => {
    const id = focusedDraftKey(newDraftSelection());
    const source = defaultSessionLaneStore.get(sessionId);
    stage(clearedSessionDraftPrefs(source, prefsOf(id), effectiveDraftProjectPath), id);
    return onGoOn({ part: { kind: 'conversation', sessionId: draftOwner(id) } });
  });

  const paneLeavesRef = useRef([leaf]);
  paneLeavesRef.current = [leaf];
  const begun = useRef<(sessionId: string) => void>(noop);
  const { paneDraftSubmitFor } = useAppSubmitRouting({
    selectionRef,
    focusedLeafIdRef: useRef(leaf.id),
    paneLeavesRef,
    navigationEpoch: useRef(0),
    resolvedDraftPrefsFor: prefsOf,
    effectiveDraftProjectPath,
    clearNewTaskPreferences: noop,
    setNewTaskDeferred: noop,
    stageCreatedSession,
    forgetDraftName: noop,
    freezeDraftName: noop,
    activateSelection: (next) => {
      if (next.kind === 'session') begun.current(next.id);
    },
    promoteSelectionInLeaf: noop,
    registerWorkspaceSelection: noop,
    seedCreatedSessionLane,
  });
  const send = useStableEvent((content: DesktopPromptContent, options?: DesktopSubmitOptions) => {
    const draft = selectionRef.current;
    if (draft.kind !== 'new') throw new Error('This window shows no draft.');
    return paneDraftSubmitFor(draft, leaf.id)(content, options);
  });
  const goOn = useStableEvent(onGoOn);
  const submit = useCallback(
    async (content: DesktopPromptContent, options?: DesktopSubmitOptions): Promise<unknown> => {
      const id = focusedDraftKey(selectionRef.current);
      const session = new Promise<string>((resolve) => {
        begun.current = resolve;
      });
      const settle = begun.current;
      void goOn(
        session.then(async (sessionId) => {
          if (!sessionId) return null;
          releaseWorktreeDraft(id);
          return { part: { kind: 'conversation', sessionId }, handover: { panels: await collectArrivedPanels() } };
        }),
        'became'
      );
      try {
        return await send(content, options);
      } finally {
        settle('');
      }
    },
    [goOn, send]
  );
  const stageModel = useStableEvent((picked: DesktopModelSelection) => {
    const remembered = routePreferenceStore.remember(picked);
    stage({ modelSelection: remembered });
    fillEmptyLead(remembered);
  });
  /** A model picked for the window's session: the Lead takes it while there is none. */
  const sessionModelApplied = useStableEvent(
    (picked: DesktopModelSelection, options?: { modelChoice?: boolean; agentChat?: boolean }) => {
      if (options?.modelChoice === true && options.agentChat !== true) fillEmptyLead(picked);
    }
  );
  return { prefs: draftId ? prefsOf(draftId) : null, stage, stageModel, sessionModelApplied, clear, submit };
}
