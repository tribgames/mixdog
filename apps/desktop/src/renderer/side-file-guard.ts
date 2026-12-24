// One file must never be mounted in two editors: two sessions on one Monaco
// model each keep their own saved baseline, so the second save would be stale.
import {
  planSideFileOpen,
  sideFileDirtyKey,
  sideFileKey,
  sideFileTabDirtyKey,
  type PaneSideDockFile,
} from './side-file-tabs';

export { sideFileDirtyKey };

type SideFileTarget = { project: string; rel: string; accessToken?: string };

type SideFileDockRequest = { preview?: boolean; from?: string; sidePreview?: boolean };

export type OpenFileTab = (
  project: string,
  rel: string,
  line?: number,
  accessToken?: string,
  preview?: boolean,
  mode?: 'preview' | 'pinned'
) => void;

export interface SideFileGuardDeps {
  /** Every file tab of every pane's side dock, in tab order; `held`: another
   *  tab's than the one the pane shows (in front or held behind it). */
  sideFiles(): ReadonlyArray<{ leafId: string; file: PaneSideDockFile; active?: boolean; held?: boolean }>;
  /** Keys of the file tabs open in any pane. */
  mainTabKeys(): ReadonlySet<string>;
  isDirty(key: string): boolean;
  clearDirty(key: string): void;
  /** Shows the unsaved-changes dialog; `proceed` runs after Save or Discard. */
  confirm(key: string, target: SideFileTarget, proceed: () => void): void;
  dockOpenFile(
    leafId: string,
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    column?: number,
    request?: SideFileDockRequest
  ): void;
  /** Closes one file tab (the active one without a key). */
  dockCloseFile(leafId: string, fileKey?: string): void;
  dockActivateFile(leafId: string, fileKey: string): void;
  openMainTab: OpenFileTab;
  /** Link preview setting; ON when absent. */
  linkPreview?(): boolean;
  /** Single-tab mode: the pane whose side dock every file open goes to ('' or
   *  absent: files open as main tabs). */
  singleTabLeaf?(): string;
  now?(): number;
}

export function createSideFileGuard(deps: SideFileGuardDeps) {
  /** Runs `proceed` now, or after the dialog when that tab has unsaved edits. */
  const whenSideFileSettled = (file: SideFileTarget, proceed: () => void) => {
    const key = sideFileDirtyKey(file);
    if (!deps.isDirty(key)) {
      proceed();
      return;
    }
    deps.confirm(key, file, () => {
      deps.clearDirty(key);
      proceed();
    });
  };

  /** Closes one tab, confirming its unsaved edits first. */
  const closeSideFileTab = (leafId: string, fileKey: string, then?: () => void) => {
    const held = deps.sideFiles().find((entry) => entry.leafId === leafId && sideFileKey(entry.file) === fileKey);
    const finish = () => {
      deps.dockCloseFile(leafId, fileKey);
      then?.();
    };
    if (!held) finish();
    else whenSideFileSettled(held.file, finish);
  };

  /** The file tabs of the tab a pane shows (not another tab's). */
  const frontTabs = (leafId: string) => deps.sideFiles().filter((entry) => entry.leafId === leafId && !entry.held);

  /** Closes `tabs` in turn, one confirmation per dirty tab; a cancelled one keeps it and those after it. `show` is
   *  activated as the active tab closes. */
  const closeInTurn = (
    leafId: string,
    tabs: ReturnType<typeof frontTabs>,
    { show, then }: { show?: string; then?: () => void }
  ) => {
    const closeFrom = (index: number) => {
      const entry = tabs[index];
      if (!entry) {
        then?.();
        return;
      }
      whenSideFileSettled(entry.file, () => {
        if (show && entry.active) deps.dockActivateFile(leafId, show);
        deps.dockCloseFile(leafId, sideFileKey(entry.file));
        closeFrom(index + 1);
      });
    };
    closeFrom(0);
  };

  /** Closes several of the pane's file tabs, not all; `show` takes the active one's place when it is among them. */
  const closeSideFileTabs = (leafId: string, fileKeys: readonly string[], show?: string) =>
    closeInTurn(
      leafId,
      frontTabs(leafId).filter((entry) => fileKeys.includes(sideFileKey(entry.file))),
      { show }
    );

  /** Closes every tab of the pane's dock, one confirmation per dirty tab. */
  const closeSideFile = (leafId: string, then?: () => void) => {
    const tabs = frontTabs(leafId);
    if (tabs.length === 0) deps.dockCloseFile(leafId);
    closeInTurn(leafId, tabs, { then });
  };

  /** A file open from anywhere (explorer, quick open, search, links): with a
   *  single tab it goes to the pane's side dock, so the pane keeps showing its
   *  conversation; else a main tab. */
  const openFileTab: OpenFileTab = (project, rel, line, accessToken, preview, mode) => {
    const leafId = deps.singleTabLeaf?.() ?? '';
    if (leafId) openFileInSideDock(leafId, project, rel, line, accessToken, undefined, undefined, mode !== 'preview');
    else openMainTab(project, rel, line, accessToken, preview, mode);
  };

  /** A main tab for a file shown in a side dock takes the file over: the side
   *  editor closes first (confirming unsaved edits), so one model never has
   *  two editors. This is also what "Open in main tab" does. */
  const openMainTab: OpenFileTab = (project, rel, line, accessToken, preview, mode) => {
    const key = sideFileKey({ project, rel, accessToken });
    const holder = deps.sideFiles().find((entry) => sideFileKey(entry.file) === key && !entry.file.sidePreview);
    if (!holder) {
      deps.openMainTab(project, rel, line, accessToken, preview, mode);
      return;
    }
    whenSideFileSettled(holder.file, () => {
      deps.dockCloseFile(holder.leafId, key);
      deps.openMainTab(project, rel, line, accessToken, preview, mode);
    });
  };

  /** A transcript file link or Files-tree open: a tab in the pane's side
   *  dock (the preview tab under Link preview; a file with a tab is just
   *  activated). A dirty tab the open would drop is confirmed first. A file
   *  already open in a main tab or another pane's dock stays there.
   *  `from` is the tab the link was followed from; `pinned` opens a normal
   *  tab even under Link preview (a phone Files-tree tap). */
  const openFileInSideDock = (
    leafId: string,
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    column?: number,
    from?: string,
    pinned?: boolean
  ) => {
    const preview = !pinned && (deps.linkPreview?.() ?? true);
    const request: SideFileDockRequest = { preview, ...(from ? { from } : {}) };
    const dockOpen = () => deps.dockOpenFile(leafId, project, rel, line, accessToken, column || undefined, request);
    const key = sideFileKey({ project, rel, accessToken });
    const holder = deps.sideFiles().find((entry) => sideFileKey(entry.file) === key);
    if (holder?.leafId === leafId && !holder.held) {
      dockOpen();
      return;
    }
    // Another tab's in this pane counts as elsewhere: one file, one editor.
    if (holder && deps.singleTabLeaf?.() && !deps.mainTabKeys().has(key)) {
      // With a single tab no main tab takes it: shown in the dock that has it,
      // or, held behind a tab the pane no longer shows, moved to this dock,
      // its editor and edits with it (side-file-editor-portals).
      if (holder.held) {
        deps.dockCloseFile(holder.leafId, key);
        if (deps.isDirty(sideFileDirtyKey(holder.file))) request.preview = false;
        dockOpen();
      } else deps.dockOpenFile(holder.leafId, project, rel, line, accessToken, column || undefined, request);
      return;
    }
    if (holder || deps.mainTabKeys().has(key)) {
      openMainTab(project, rel, line, accessToken);
      return;
    }
    const tabs = frontTabs(leafId);
    const activeTab = tabs.find((entry) => entry.active);
    const plan = planSideFileOpen(
      { files: tabs.map((entry) => entry.file), active: activeTab ? sideFileKey(activeTab.file) : null },
      { project, rel, accessToken },
      0,
      {
        preview,
        from,
        now: deps.now?.(),
        isDirty: (fileKey) => deps.isDirty(sideFileTabDirtyKey(fileKey)),
      }
    );
    const dropFrom = (index: number) => {
      const file = plan.removed[index];
      if (!file) {
        dockOpen();
        return;
      }
      if (!deps.isDirty(sideFileDirtyKey(file))) {
        dropFrom(index + 1);
        return;
      }
      whenSideFileSettled(file, () => {
        deps.dockCloseFile(leafId, sideFileKey(file));
        dropFrom(index + 1);
      });
    };
    dropFrom(0);
  };

  /** "Open Preview to the Side": the file a main tab edits, as a read-only
   *  rendered tab in the pane's dock; it mounts no editor of its own. */
  const openPreviewToSide = (leafId: string, project: string, rel: string, accessToken?: string) => {
    deps.dockOpenFile(leafId, project, rel, undefined, accessToken, undefined, { preview: false, sidePreview: true });
  };

  return { closeSideFile, closeSideFileTab, closeSideFileTabs, openFileTab, openFileInSideDock, openPreviewToSide };
}
