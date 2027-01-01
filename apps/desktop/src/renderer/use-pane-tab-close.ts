import { conversationTab } from './separate/draft-part';
import { withTabsOut } from './separate/out-parts';
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';

import { disposeTerminalPane } from './lazy-widgets';
import { nextWorkspaceTabAfterClose } from './nav-types';
import type { NavigationSelection, WorkspaceTab } from './navigation';
import { paneActiveSelection } from './pane-layout';
import { paneDockOwnerOf, paneDockOwners, sideFilesWithoutPlace, type PaneSideDockEntry } from './pane-side-dock-model';
import type { usePaneWorkspace } from './pane-workspace-state';
import { getSessionTabMode, isSingleTabView } from './session-tab-mode';
import { sideFileKey, type SideFileRef } from './side-file-tabs';
import { fileBaseName, navigationKey, newDraftSelection } from './text-format';
import { useStableEvent } from './use-stable-event';
import { type EditorSaveHandle, type UnsavedFile, useUnsavedQuestion } from './use-unsaved-question';

export type { EditorSaveHandle };

type PaneWorkspace = ReturnType<typeof usePaneWorkspace>;

export type ConversationHandoff = {
  kind: 'close';
  leafId: string;
  selection: Extract<NavigationSelection, { kind: 'session' | 'new' }>;
};

/** Opens the conversation a closing view makes way for. */
type OpenInPlace = () => unknown;

/** A file whose place goes with `tab`, the one that leads to it: its own, or for a side file that of its `owner`. */
type LeavingFile = SideFileRef & UnsavedFile & { leafId: string; tab?: WorkspaceTab; owner?: string };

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
  paneSideDocks: {
    docks: Readonly<Record<string, PaneSideDockEntry>>;
    activateFile(leafId: string, fileKey: string, owner: string): void;
    releaseRestored(owner: string): void;
  };
  dirtyFileKeys: ReadonlySet<string>;
  editorSaveHandles: MutableRefObject<Map<string, EditorSaveHandle>>;
  handleFileDirty(key: string, dirty: boolean): void;
  setTabs: Dispatch<SetStateAction<WorkspaceTab[]>>;
  pendingConversationHandoff: MutableRefObject<ConversationHandoff | null>;
  setConversationHandoff: Dispatch<SetStateAction<ConversationHandoff | null>>;
  openSession(sessionId: string): Promise<void>;
  navigateTab(tab: WorkspaceTab, leafId?: string): void;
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
  const {
    askEdits,
    askUnsaved,
    cancelPendingTabClose,
    confirmSideFileExit,
    discardAndClosePendingTab,
    pendingUnsavedClose,
    saveAndClosePendingTab,
    unsavedCloseBusy,
    unsavedCloseError,
  } = useUnsavedQuestion({ dirtyFileKeys, editorSaveHandles, handleFileDirty });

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

  /** The side files no tab leads to after `change`, once `closed` (`paneDockOwnerOf`) are gone. */
  const leaving = useStableEvent((change: () => void, closed: readonly string[]): LeavingFile[] => {
    const { leaves } = paneWorkspace.now();
    const next = withTabsOut(paneDockOwners(paneWorkspace.after(change)));
    return sideFilesWithoutPlace(paneSideDocks.docks, next, closed).map((file) => {
      const { leafId, owner } = file;
      const open = leaves.find(({ id }) => id === leafId)?.tabs.find((entry) => paneDockOwnerOf(entry) === owner);
      // With a single tab a conversation can keep its files while another has its place.
      const selection = open ?? (owner ? conversationTab(owner) : undefined);
      const tab = selection && { key: navigationKey(selection), title: '', selection };
      return { ...file, title: fileBaseName(file.rel), tab };
    });
  });

  /** Shows the first file whose editor has yet to bring its edit back, which it then does. False: there is none. */
  const broughtUp = useStableEvent((waiting: readonly LeavingFile[]): boolean => {
    const file = waiting.find((entry) => entry.tab);
    if (!file?.tab) return false;
    paneWorkspace.activateTab(file.leafId, file.tab.key);
    navigateTab(file.tab, file.leafId);
    if (file.owner !== undefined) paneSideDocks.activateFile(file.leafId, sideFileKey(file), file.owner);
    return true;
  });

  /** Runs `run` after one save question about every unsaved one of `files`, whose place goes with it. */
  const settle = (files: () => LeavingFile[], run: () => void, settled: readonly string[] = []) =>
    askEdits(
      () => files().filter((file) => !settled.includes(file.key)),
      ({ unsaved, waiting }) => {
        if (broughtUp(waiting)) return;
        const asked = [...settled, ...unsaved.map((file) => file.key)];
        if (unsaved.length) askUnsaved(unsaved, () => settle(files, run, asked));
        else run();
      }
    );

  const changePanes = useStableEvent((change: () => void, run: () => void, closed: readonly string[] = []) =>
    settle(() => leaving(change, closed), run)
  );

  /** The files whose place goes with `tab`: its own, and those beside it. */
  const filesOf = (leafId: string, tab: WorkspaceTab, replace?: OpenInPlace): LeavingFile[] => {
    const { selection, key, title } = tab;
    const shared = tabOpenInOtherLeaf(paneWorkspace.now().leaves, leafId, key);
    const beside = leaving(() => {
      if (replace) paneWorkspace.promoteInLeaf(leafId, newDraftSelection(), key);
      else paneWorkspace.closeTab(leafId, key);
    }, [paneDockOwnerOf(selection)]);
    return selection.kind === 'file' && !shared ? [{ ...selection, key, title, leafId, tab }, ...beside] : beside;
  };

  const closeTab = (leafId: string, tab: WorkspaceTab, replace?: OpenInPlace) =>
    settle(
      () => filesOf(leafId, tab, replace),
      () => closeTabNow(leafId, tab, replace)
    );

  /** Closes `tabs`, or with a file among them that has to come up first, those without an edit. */
  const closeTabs = (leafId: string, ...tabs: WorkspaceTab[]) =>
    askEdits(
      () => (tabs.length > 1 ? tabs.flatMap((tab) => filesOf(leafId, tab)) : []),
      ({ unsaved, waiting }) => {
        const stay = broughtUp(waiting) ? [...unsaved, ...waiting].map((file) => file.key) : [];
        for (const tab of tabs)
          if (!filesOf(leafId, tab).some((file) => stay.includes(file.key))) closeTab(leafId, tab);
      }
    );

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

  return {
    askEdits,
    cancelPendingTabClose,
    changePanes,
    closeSessions,
    closeTab: closeTabs,
    confirmSideFileExit,
    discardAndClosePendingTab,
    openOverShownView,
    pendingUnsavedClose,
    saveAndClosePendingTab,
    unsavedCloseBusy,
    unsavedCloseError,
  };
}
