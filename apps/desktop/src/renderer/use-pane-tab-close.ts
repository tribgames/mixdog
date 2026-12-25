import { withTabsOut } from './separate/out-parts';
import { useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';

import { t } from './i18n';
import { disposeTerminalPane } from './lazy-widgets';
import { nextWorkspaceTabAfterClose } from './nav-types';
import type { NavigationSelection, WorkspaceTab } from './navigation';
import { paneActiveSelection } from './pane-layout';
import { paneDockOwnerOf, paneDockOwners, unsavedWithoutPlace, type PaneSideDockEntry } from './pane-side-dock-model';
import type { usePaneWorkspace } from './pane-workspace-state';
import { getSessionTabMode, isSingleTabView } from './session-tab-mode';
import { sideFileDirtyKey, sideFileTabDirtyKey } from './side-file-tabs';
import { fileBaseName, navigationKey, newDraftSelection } from './text-format';
import { useStableEvent } from './use-stable-event';

type PaneWorkspace = ReturnType<typeof usePaneWorkspace>;

export type ConversationHandoff = {
  kind: 'close';
  leafId: string;
  selection: Extract<NavigationSelection, { kind: 'session' | 'new' }>;
};

export interface EditorSaveHandle {
  save(): Promise<boolean>;
  discard(): Promise<void>;
}

/** Opens the conversation a closing view makes way for. */
type OpenInPlace = () => unknown;

interface UnsavedFile {
  /** Its key among the dirty files and the save handles. */
  key: string;
  title: string;
}

/** One Save / Discard / Cancel question; `proceed` runs once the files are saved or discarded. */
interface PendingUnsavedClose {
  files: readonly UnsavedFile[];
  proceed: () => void;
}

/** A tab that shows a conversation (a draft, a session or a project's). */
function isConversationKind(kind: string): boolean {
  return kind === 'new' || kind === 'session' || kind === 'project';
}

function tabOpenInOtherLeaf(leaves: PaneWorkspace['leaves'], leafId: string, tabKey: string): boolean {
  return leaves.some(
    (entry) => entry.id !== leafId && entry.tabs.some((selection) => navigationKey(selection) === tabKey)
  );
}

function fallbackTabAfterClose(
  leaves: PaneWorkspace['leaves'],
  leaf: PaneWorkspace['leaves'][number],
  tab: WorkspaceTab
): WorkspaceTab | undefined {
  const leafTabs: WorkspaceTab[] = leaf.tabs.map((selection) => ({
    key: navigationKey(selection),
    title: '',
    selection,
  }));
  const groupFallback = nextWorkspaceTabAfterClose(leafTabs, tab.key);
  if (groupFallback) return groupFallback;
  const neighbor = leaves.find((entry) => entry.id !== leaf.id);
  if (!neighbor) return undefined;
  const selection = paneActiveSelection(neighbor);
  return selection ? { key: navigationKey(selection), title: '', selection } : undefined;
}

export function usePaneTabClose({
  paneWorkspace,
  paneSideDocks,
  dirtyFileKeys,
  editorSaveHandles,
  handleFileDirty,
  setTabs,
  pendingConversationHandoff,
  setConversationHandoff,
  openSession,
  navigateTab,
  selectionRef,
  viewedSessionRef,
  unreadViewedSessionRef,
  setSelection,
  setRequestedSessionId,
  setComposerFocusRequest,
  lastSessionStorageKey,
  forgetDraftName,
}: {
  paneWorkspace: PaneWorkspace;
  /** The pane docks: dirty side files are confirmed before their place goes. */
  paneSideDocks: { docks: Readonly<Record<string, PaneSideDockEntry>>; releaseRestored(owner: string): void };
  dirtyFileKeys: ReadonlySet<string>;
  editorSaveHandles: MutableRefObject<Map<string, EditorSaveHandle>>;
  handleFileDirty(key: string, dirty: boolean): void;
  setTabs: Dispatch<SetStateAction<WorkspaceTab[]>>;
  pendingConversationHandoff: MutableRefObject<ConversationHandoff | null>;
  setConversationHandoff: Dispatch<SetStateAction<ConversationHandoff | null>>;
  openSession(sessionId: string): Promise<void>;
  navigateTab(tab: WorkspaceTab): void;
  selectionRef: MutableRefObject<NavigationSelection>;
  viewedSessionRef: MutableRefObject<string>;
  unreadViewedSessionRef: MutableRefObject<string>;
  setSelection: Dispatch<SetStateAction<NavigationSelection>>;
  setRequestedSessionId: Dispatch<SetStateAction<string>>;
  setComposerFocusRequest: Dispatch<SetStateAction<number>>;
  lastSessionStorageKey: string;
  /** Drops the name of a draft whose tab closed. */
  forgetDraftName(draft: Extract<WorkspaceTab['selection'], { kind: 'new' }>): void;
}) {
  const [pendingUnsavedCloses, setPendingUnsavedCloses] = useState<PendingUnsavedClose[]>([]);
  const pendingUnsavedClose = pendingUnsavedCloses[0] ?? null;
  const [unsavedCloseBusy, setUnsavedCloseBusy] = useState(false);
  const [unsavedCloseError, setUnsavedCloseError] = useState('');

  // Every close reads the panes as the close before it left them: a menu's
  // "Close Others" closes several tabs before the next render.
  const releaseClosedTab = (leafId: string, tab: WorkspaceTab) => {
    if (!tabOpenInOtherLeaf(paneWorkspace.now().leaves, leafId, tab.key)) {
      if (tab.selection.kind === 'file') {
        handleFileDirty(tab.key, false);
        editorSaveHandles.current.delete(tab.key);
      }
      if (tab.selection.kind === 'terminal') void disposeTerminalPane(tab.selection.id);
      if (tab.selection.kind === 'browser') void window.mixdogDesktop?.browserReleasePage?.(tab.selection.id);
      // A sole New task pane stays open when closed, so the layout sweep never sees its draft leave.
      if (tab.selection.kind === 'new') forgetDraftName(tab.selection);
      setTabs((current) => current.filter((item) => item.key !== tab.key));
    }
    paneWorkspace.closeTab(leafId, tab.key);
  };

  const resetToNewTask = () => {
    selectionRef.current = { kind: 'new' };
    viewedSessionRef.current = '';
    unreadViewedSessionRef.current = '';
    setSelection({ kind: 'new' });
    setRequestedSessionId('');
    try {
      window.localStorage.removeItem(lastSessionStorageKey);
    } catch {
      /* best-effort */
    }
  };

  /** Single tab: a closed view gives way to the pane's conversation, the session last in front before any other, or to
   *  a new task; never to another view, which nothing on screen would tell from the closed one. Undefined: the closed
   *  view was the pane's only tab. */
  const conversationAfterView = (leaf: PaneWorkspace['leaves'][number]): WorkspaceTab | undefined => {
    if (leaf.tabs.length === 1) return undefined;
    const current = navigationKey(selectionRef.current);
    const selection =
      leaf.tabs.find((entry) => entry.kind === 'session' && navigationKey(entry) === current) ??
      leaf.tabs.findLast((entry) => entry.kind === 'session') ??
      leaf.tabs.findLast((entry) => entry.kind === 'new') ??
      newDraftSelection();
    return { key: navigationKey(selection), title: '', selection };
  };

  const closeTabNow = (leafId: string, tab: WorkspaceTab, replace?: OpenInPlace) => {
    if (replace) {
      replace();
      const shown = paneWorkspace.now().leaves.find((entry) => entry.id === leafId);
      if (shown && shown.activeKey !== tab.key) releaseClosedTab(leafId, tab);
      return;
    }
    const { leaves, focusedLeafId } = paneWorkspace.now();
    const leaf = leaves.find((entry) => entry.id === leafId);
    if (!leaf) return;
    const wasActive = leafId === focusedLeafId && tab.key === leaf.activeKey;
    if (!wasActive) {
      releaseClosedTab(leafId, tab);
      return;
    }
    if (getSessionTabMode() === 'single' && isSingleTabView(tab.selection.kind)) {
      const conversation = conversationAfterView(leaf);
      if (conversation) {
        releaseClosedTab(leafId, tab);
        paneWorkspace.activateTab(leafId, conversation.key);
        navigateTab(conversation);
        return;
      }
    }
    const fallback = fallbackTabAfterClose(leaves, leaf, tab);
    const closingSession = isConversationKind(tab.selection.kind);
    if (closingSession && fallback?.selection.kind === 'session') {
      if (tab.selection.kind === 'session' || tab.selection.kind === 'new') {
        const handoff: ConversationHandoff = {
          kind: 'close',
          leafId,
          selection: tab.selection,
        };
        pendingConversationHandoff.current = handoff;
        setConversationHandoff(handoff);
      }
      releaseClosedTab(leafId, tab);
      void openSession(fallback.selection.id);
      return;
    }
    releaseClosedTab(leafId, tab);
    if (fallback) navigateTab(fallback);
    else resetToNewTask();
    if (!closingSession && fallback && isConversationKind(fallback.selection.kind)) {
      setComposerFocusRequest((value) => value + 1);
    }
  };

  const askUnsaved = (files: readonly UnsavedFile[], proceed: () => void) => {
    setUnsavedCloseError('');
    setPendingUnsavedCloses((queue) =>
      queue.some((entry) => entry.files[0].key === files[0].key) ? queue : [...queue, { files, proceed }]
    );
  };

  /** Runs `run`, whose pane commands are `change`, after one save question about every unsaved file whose place goes
   *  with it: `main`, and the side files no tab leads to once `closed` (`paneDockOwnerOf`) are gone. */
  const changePanes = useStableEvent(
    (
      change: () => void,
      run: () => void = change,
      closed: readonly string[] = [],
      main?: UnsavedFile,
      settled: readonly string[] = []
    ) => {
      const isUnsaved = (key: string) => dirtyFileKeys.has(key) && !settled.includes(key);
      const files = unsavedWithoutPlace(
        paneSideDocks.docks,
        withTabsOut(paneDockOwners(paneWorkspace.after(change))),
        closed,
        (fileKey) => isUnsaved(sideFileTabDirtyKey(fileKey))
      ).map((file) => ({ key: sideFileDirtyKey(file), title: fileBaseName(file.rel) }));
      if (main && isUnsaved(main.key)) files.unshift(main);
      if (!files.length) run();
      else
        askUnsaved(files, () => changePanes(change, run, closed, main, [...settled, ...files.map((file) => file.key)]));
    }
  );

  const closeTab = (leafId: string, tab: WorkspaceTab, replace?: OpenInPlace) => {
    const shared = tabOpenInOtherLeaf(paneWorkspace.now().leaves, leafId, tab.key);
    changePanes(
      () => {
        if (replace) paneWorkspace.promoteInLeaf(leafId, newDraftSelection(), tab.key);
        else paneWorkspace.closeTab(leafId, tab.key);
      },
      () => closeTabNow(leafId, tab, replace),
      [paneDockOwnerOf(tab.selection)],
      tab.selection.kind === 'file' && !shared ? tab : undefined
    );
  };

  /** Archives or deletes sessions (`run`): their tabs close with them. */
  const closeSessions = (sessionIds: readonly string[], run: () => void) =>
    changePanes(
      () => {
        for (const id of sessionIds) paneWorkspace.closeTabByKey(navigationKey({ kind: 'session', id }));
      },
      () => {
        for (const id of sessionIds) paneSideDocks.releaseRestored(id);
        run();
      },
      sessionIds
    );

  /** Opens a conversation (`key`; '' for a new task) in the focused pane. Single tab: the view in front there, which
   *  nothing would lead back to, closes with it, after the save question where it applies. */
  const openOverShownView = (key: string, open: OpenInPlace) => {
    const { leaves, focusedLeafId } = paneWorkspace.now();
    const leaf = leaves.find((entry) => entry.id === focusedLeafId);
    const shown = leaf ? paneActiveSelection(leaf) : null;
    const inPlace =
      getSessionTabMode() === 'single' &&
      shown &&
      isSingleTabView(shown.kind) &&
      !tabOpenInOtherLeaf(leaves, focusedLeafId, key);
    if (!inPlace) {
      open();
      return;
    }
    const title = shown.kind === 'file' ? fileBaseName(shown.rel) : '';
    closeTab(focusedLeafId, { key: navigationKey(shown), title, selection: shown }, open);
  };

  /** The files of the question in front are saved or discarded: its action goes on. */
  const settlePending = ({ files, proceed }: PendingUnsavedClose) => {
    setPendingUnsavedCloses((queue) => queue.slice(1));
    setUnsavedCloseError('');
    for (const file of files) handleFileDirty(file.key, false);
    proceed();
  };

  const saveAndClosePendingTab = async () => {
    const pending = pendingUnsavedClose;
    if (!pending || unsavedCloseBusy) return;
    const handles = pending.files.flatMap((file) => editorSaveHandles.current.get(file.key) ?? []);
    if (handles.length < pending.files.length) {
      setUnsavedCloseError(t('The editor is unavailable. Return to the file and try again.'));
      return;
    }
    setUnsavedCloseBusy(true);
    setUnsavedCloseError('');
    let saved = true;
    for (const handle of handles) saved = (await handle.save()) && saved;
    setUnsavedCloseBusy(false);
    if (saved) settlePending(pending);
    else setUnsavedCloseError(t('The file could not be saved. Resolve the editor error and try again.'));
  };

  /** The same question for a side-dock file; `proceed` runs once its edits are saved or discarded. */
  const confirmSideFileExit = (key: string, target: { project: string; rel: string }, proceed: () => void) =>
    askUnsaved([{ key, title: fileBaseName(target.rel) }], proceed);

  const discardAndClosePendingTab = async () => {
    const pending = pendingUnsavedClose;
    if (!pending || unsavedCloseBusy) return;
    for (const file of pending.files) await editorSaveHandles.current.get(file.key)?.discard();
    settlePending(pending);
  };

  const cancelPendingTabClose = () => {
    if (unsavedCloseBusy) return;
    setPendingUnsavedCloses([]);
    setUnsavedCloseError('');
  };

  return {
    cancelPendingTabClose,
    changePanes,
    closeSessions,
    closeTab,
    confirmSideFileExit,
    discardAndClosePendingTab,
    openOverShownView,
    pendingUnsavedClose,
    saveAndClosePendingTab,
    unsavedCloseBusy,
    unsavedCloseError,
  };
}
