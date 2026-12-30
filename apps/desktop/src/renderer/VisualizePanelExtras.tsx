import { Code, Download, ExternalLink, History, Loader, Save, Undo2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

import type { VisualizeExportFormat, VisualizePaneView, VisualizeSessionState } from '../shared/visualize';
import { dismissDesktopToast, showDesktopToast, showNoticeToast } from './desktop-toasts';
import { type ScreenNotice, WordedError } from './ErrorNotice';
import { blobFromUrl, fileDownloadFailureNotice } from './file-download-transfer';
import { confirmAction } from './app-confirm';
import { isSshConnectionWindow } from './desktop-connection';
import { openConfirmedFile } from './file-launch-confirmation';
import { t } from './i18n';
import type { DockAction, DockExternalOpen } from './pane-dock-chrome';
import { downloadBlob, visualizePaneHasSource, visualizeSourceFileName } from './visualize-source';
import { readVisualizeInlineBody } from './visualize-inline-body';
import { startPaneDownload } from './visualize-pane-download';
import { downloadVisualizeExport, visualizeRemoteExportAvailable } from './visualize-remote-export';
import {
  exportVisualizeTab,
  reopenVisualizeTargets,
  requestVisualizeVersion,
  restoreVisualizeVersion,
  toggleVisualizeCompare,
  visualizeExportPane,
  visualizeHistoryTime,
  visualizeVersionPosition,
} from './visualize-store';
import { missingTarget } from './visualize-failure';
import { useVisualizeSoloPane } from './visualize-solo-pane';

type Tab = VisualizeSessionState['tabs'][number];

type Notice = { error: false; text: string } | { error: true; notice: ScreenNotice };

/** "v3": the number of versions an entry kept (not a sentence to translate). */
const versionTag = (count: number): string => 'v'.concat(String(count));

/** The main process words a deleted target for the model; say it in the UI language. */
const missingTargetMessage = (reason: unknown): string => {
  const file = missingTarget(reason);
  return file ? t('File not found (it may have been deleted or moved): {{file}}', { file }) : '';
};

/** A failed command as a toast notice: a worded cause as is, else the raw
 *  failure headed by the command that failed. */
const visualizeFailureNotice = (reason: unknown, failed: string): Notice => ({
  error: true,
  notice: missingTargetMessage(reason) || fileDownloadFailureNotice(reason, failed),
});

/** The name a pane's file is saved under: its own (the label of an index file is its folder's). An Office document comes as
 *  its PDF conversion from an older PC, and where this device has to be handed it whole. */
const paneFileName = (pane: VisualizePaneView, mime: string): string => {
  const name = pane.target.split('/').pop() || pane.label;
  return pane.kind === 'document' && mime === 'application/pdf' ? `${name}.pdf` : name;
};

/** Download pane `index` to this device (paired remote clients): inline
 *  content and HTML pages as text, everything else as the file it shows. */
async function downloadPane(
  sessionId: string,
  tabId: string,
  revision: number,
  index: number,
  pane: VisualizePaneView
): Promise<void> {
  const api = window.mixdogDesktop;
  if (pane.inline) {
    const inline = await readVisualizeInlineBody(pane, { sessionId, tabId, revision, index });
    await downloadBlob(new Blob([inline.source], { type: 'text/plain' }), visualizeSourceFileName(pane));
    return;
  }
  const open = () => api?.visualizePaneSource?.(sessionId, tabId, index, { asFile: true });
  let source = await open();
  if (source?.file) {
    const again = async () => {
      const file = (await open())?.file;
      if (!file) throw new WordedError(t('Source unavailable'));
      return file;
    };
    const name = paneFileName(pane, source.file.mime);
    if (await startPaneDownload({ sessionId, key: `${tabId}:${index}`, name }, source.file, again)) return;
    source = await api?.visualizePaneSource?.(sessionId, tabId, index);
  }
  if (source?.srcdoc !== undefined) {
    try {
      // `srcdoc` may be the page's start alone, and without its large pictures.
      const html = source.whole ? await source.whole() : source.srcdoc;
      await downloadBlob(new Blob([html], { type: 'text/html' }), visualizeSourceFileName({ label: pane.label }));
    } finally {
      source.close?.();
    }
    return;
  }
  if (!source?.url) throw new WordedError(t('Source unavailable'));
  try {
    const blob = await blobFromUrl(source.url);
    await downloadBlob(blob, paneFileName(pane, blob.type));
  } finally {
    URL.revokeObjectURL(source.url);
  }
}

/** The header's version button and its menu: versions newest first (the
 *  shown one checked), Back to live while a kept version is shown, Compare,
 *  and Restore for a kept version of a file tab. Null until the tab keeps two
 *  versions. A step, a Compare or a restore the host refuses is reported
 *  through `setNotice`. */
export function visualizeVersionActions(
  sessionId: string,
  tab: Tab,
  setNotice: (notice: Notice) => void
): DockAction | null {
  const position = visualizeVersionPosition(tab);
  if (!position) return null;
  const snapshot = tab.version ?? null;
  const liveUnkept = tab.liveUnkept === true;
  const refused = (reason: unknown) => setNotice(visualizeFailureNotice(reason, t("Couldn't switch versions.")));
  const showLive = () => {
    void requestVisualizeVersion(sessionId, tab.id, null).catch(refused);
  };
  const show = (version: number | null) => {
    // Comparing stays on: the newest version then sits beside live.
    const step = tab.compare
      ? requestVisualizeVersion(sessionId, tab.id, version ?? position.newest, true)
      : requestVisualizeVersion(sessionId, tab.id, version);
    void step.catch(refused);
  };
  const restore = () => {
    if (snapshot === null) return;
    const files = [...new Set(tab.panes.filter((pane) => pane.version !== undefined).map((pane) => pane.target))].join(
      ', '
    );
    // Kept page assets that changed since: other pages may share them.
    const assets = tab.restoreAssets ?? [];
    const message = assets.length
      ? t('Restore v{{n}}? This overwrites {{files}} in the project, and also restores {{assets}}.', {
          n: snapshot,
          files,
          assets: assets.join(', '),
        })
      : t('Restore v{{n}}? This overwrites {{files}} in the project.', { n: snapshot, files });
    void confirmAction(message, { confirmLabel: t('Restore'), danger: true }).then((approved) => {
      if (!approved) return;
      return restoreVisualizeVersion(sessionId, tab.id, snapshot, assets).catch(refused);
    });
  };
  const list = [...(tab.versions ?? [])].reverse();
  const items: DockAction[] = [];
  if (snapshot !== null) {
    items.push({ id: 'version-live', label: t('Back to current version'), icon: Undo2, onSelect: showLive });
  } else if (liveUnkept) {
    items.push({ id: 'version-live', label: t('Current version'), checked: true, onSelect: showLive });
  }
  list.forEach((version, index) => {
    const isCurrentKept = version.n === position.newest && !liveUnkept;
    items.push({
      id: `version-${version.n}`,
      label: isCurrentKept ? t('v{{n}} · current', { n: version.n }) : versionTag(version.n),
      detail: visualizeHistoryTime(version.at),
      checked: version.n === position.shown,
      separatorBefore: index === 0 && (snapshot !== null || liveUnkept),
      onSelect: () => (isCurrentKept && !tab.compare ? show(null) : show(version.n)),
    });
  });
  items.push({
    id: 'version-compare',
    label: t('Compare'),
    checked: tab.compare === true,
    checkbox: true,
    separatorBefore: true,
    onSelect: () => void toggleVisualizeCompare(sessionId, tab).catch(refused),
  });
  if (snapshot !== null && !tab.panes.some((pane) => pane.inline)) {
    items.push({ id: 'version-restore', label: t('Restore'), onSelect: restore });
  }
  let detail = t('v{{n}} · current', { n: position.newest });
  if (snapshot !== null) detail = t('Viewing v{{n}} · read-only', { n: snapshot });
  else if (liveUnkept) detail = t('Current version');
  return {
    id: 'versions',
    label: t('Versions'),
    detail,
    icon: History,
    attention: snapshot !== null,
    submenu: items,
    onSelect: () => {},
  };
}

/** The mark of the running turn's own tab, shown because the user asked for it while the turn still writes it. */
function visualizeTurnWorkAction(
  tab: Pick<Tab, 'turnWork'>,
  setNotice: (notice: Notice | null) => void
): DockAction | null {
  if (!tab.turnWork) return null;
  const label = t('In progress');
  return {
    id: 'turn-work',
    label,
    icon: Loader,
    attention: true,
    onSelect: () => setNotice({ error: false, text: label }),
  };
}

/** Toolbar actions for the active `tab` (null = none open). */
export function useVisualizePanelExtras(
  sessionId: string,
  tab: Tab | null,
  remote: boolean,
  initialSource: readonly string[] = []
): { actions: DockAction[]; external: DockExternalOpen; sourceOn: boolean; sourceTabs: string[] } {
  const tabId = tab?.id ?? '';
  const [sourceTabs, setSourceTabs] = useState<ReadonlySet<string>>(
    () => new Set(initialSource.map((id) => `${sessionId}\0${id}`))
  );
  // One toast at a time per panel; a newer outcome replaces the previous one.
  const toast = useRef<string | undefined>(undefined);
  const setNotice = useCallback((notice: Notice | null) => {
    dismissDesktopToast(toast.current);
    if (!notice) {
      toast.current = undefined;
      return;
    }
    toast.current = notice.error
      ? showNoticeToast(notice.notice, { scope: 'visualize' })
      : showDesktopToast(notice.text, 'info', { scope: 'visualize' });
  }, []);
  // A file just saved to the project, offered as "Open" in the ⋯ menu.
  const [saved, setSaved] = useState<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: session and tab are the reset triggers
  useEffect(() => {
    setNotice(null);
    setSaved(null);
  }, [sessionId, tabId]);

  const sourceKey = `${sessionId}\0${tabId}`;
  const sourceOn = tab !== null && sourceTabs.has(sourceKey);
  const actions: DockAction[] = [];
  if (tab?.panes.some(visualizePaneHasSource)) {
    actions.push({
      id: 'source',
      label: t('Source'),
      icon: Code,
      checked: sourceOn,
      checkbox: true,
      onSelect: () =>
        setSourceTabs((current) => {
          const next = new Set(current);
          if (!next.delete(sourceKey)) next.add(sourceKey);
          return next;
        }),
    });
  }

  const turnWork = tab ? visualizeTurnWorkAction(tab, setNotice) : null;
  if (turnWork) actions.push(turnWork);

  const versions = tab ? visualizeVersionActions(sessionId, tab, setNotice) : null;
  if (versions) actions.push(versions);

  const index = tab ? visualizeExportPane(tab) : 0;
  const pane = tab?.panes[index];
  // ↗, Save file as… and Download / Share act on the file on screen: the pane shown alone, else the exported one.
  const solo = useVisualizeSoloPane(sessionId, tabId, tab?.panes.length ?? 0);
  const shownIndex = solo ?? index;
  const shownPane = tab?.panes[shownIndex];
  const splitShown = solo === null && (tab?.panes.length ?? 0) > 1;
  const paneIsFile = shownPane !== undefined && !shownPane.inline && shownPane.kind !== 'html';
  // A picture of the view is for what has no picture or file of its own to save: a page, a drawing, panes side by side.
  const pictureOffered = splitShown || !paneIsFile;
  const run = (task: Promise<unknown>, failed: string) =>
    task.catch((reason: unknown) => setNotice(visualizeFailureNotice(reason, failed)));
  const exportTo = (format: VisualizeExportFormat) => {
    // What follows the save dialog takes a moment: say so, and never
    // leave an earlier notice standing for a finished or canceled export.
    const file = format === 'file';
    setNotice(format === 'project' ? null : { error: false, text: file ? t('Saving…') : t('Exporting…') });
    return run(
      exportVisualizeTab(sessionId, tabId, format, file ? shownIndex : index).then((result) => {
        if (result?.canceled) {
          setNotice(null);
          return;
        }
        if (!result?.path) throw new WordedError(t('The export did not produce a file'));
        const path = format === 'project' ? result.path : (result.path.split(/[\\/]/).pop() ?? result.path);
        setNotice({ error: false, text: t('Saved to {{path}}', { path }) });
        if (format === 'project' && result.openable) setSaved(result.path);
      }),
      file ? t("Couldn't save this file.") : t("Couldn't export this view.")
    );
  };
  let external: DockExternalOpen = remote
    ? { label: t('Download / Share') }
    : { label: t('Open externally — no file') };
  if (tab && pane) {
    if (remote) {
      external = {
        label: t('Download / Share'),
        onOpen: () =>
          void run(
            downloadPane(sessionId, tabId, tab.revision, shownIndex, shownPane ?? pane),
            t("Couldn't download this view.")
          ),
      };
      // PNG / PDF: rendered on the host, then this device's own download.
      if (visualizeRemoteExportAvailable()) {
        const exportRemote = (format: 'png' | 'pdf') => {
          setNotice({ error: false, text: t('Exporting…') });
          return run(
            downloadVisualizeExport(sessionId, tabId, format, index).then(() => setNotice(null)),
            t("Couldn't export this view.")
          );
        };
        if (pictureOffered) {
          actions.push({
            id: 'export-png',
            label: t('Save as PNG'),
            icon: Download,
            onSelect: () => void exportRemote('png'),
          });
        }
        if (pane.kind === 'html' || pane.kind === 'pdf') {
          actions.push({
            id: 'export-pdf',
            label: t('Save as PDF'),
            icon: Download,
            onSelect: () => void exportRemote('pdf'),
          });
        }
      }
    } else {
      const openFile = window.mixdogDesktop?.visualizeOpenFile;
      if (shownPane && !shownPane.inline && openFile && !isSshConnectionWindow()) {
        external = {
          label: t('Open in default app'),
          onOpen: () =>
            void run(
              openConfirmedFile((confirmedPath) =>
                confirmedPath
                  ? openFile(sessionId, tabId, shownIndex, confirmedPath)
                  : openFile(sessionId, tabId, shownIndex)
              ),
              t('Unable to open file')
            ),
        };
      }
      if (shownPane && paneIsFile && !isSshConnectionWindow()) {
        actions.push({
          id: 'save-file',
          label: shownPane.kind === 'image' ? t('Save image as…') : t('Save file as…'),
          ...(splitShown ? { detail: shownPane.label } : {}),
          icon: Download,
          onSelect: () => void exportTo('file'),
        });
      }
      if (pictureOffered) {
        actions.push({
          id: 'export-png',
          label: t('Save as PNG'),
          icon: Download,
          onSelect: () => void exportTo('png'),
        });
      }
      if (pane.kind === 'html') {
        actions.push({
          id: 'export-pdf',
          label: t('Save as PDF'),
          icon: Download,
          onSelect: () => void exportTo('pdf'),
        });
      }
    }
    if (pane.inline) {
      actions.push({
        id: 'export-project',
        label: t('Save to project'),
        icon: Save,
        onSelect: () => void exportTo('project'),
      });
    }
  }
  if (tab && saved) {
    const file = saved;
    actions.push({
      id: 'open-saved',
      label: t('Open'),
      detail: file,
      icon: ExternalLink,
      onSelect: () => {
        setSaved(null);
        void run(reopenVisualizeTargets(sessionId, tabId, [file], ''), t("Couldn't open {{name}}.", { name: file }));
      },
    });
  }

  const own = `${sessionId}\0`;
  return {
    actions,
    external,
    sourceOn,
    sourceTabs: [...sourceTabs].filter((key) => key.startsWith(own)).map((key) => key.slice(own.length)),
  };
}
