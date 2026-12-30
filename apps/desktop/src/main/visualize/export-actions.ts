import { writeFile } from 'node:fs/promises';
import { basename, join } from 'node:path';

import type { VisualizeCommandResult, VisualizeExportFormat, VisualizePaneView } from '../../shared/visualize';
import { EXPORT_DEADLINE_MS, exportedText, runWithExportDeadline } from './agent-export';
import type { VisualizeServiceContext } from './context';
import type { VisualizeServiceDeps } from './service';
import { MOCKUPS_DIRECTORY, mockupSlug, resolveExportOutput, saveInlineToProject, writeExportFile } from './export';
import { copyPaneFile } from './pane-source';
import {
  displayedPanes,
  exportSummary,
  problemRootsOf,
  problemsOf,
  shownLayout,
  type TabState,
  type VisualizeResult,
  view,
  withProblems,
} from './tab-state';
import { noVersion } from './tab-versions';
import { TargetNotFoundError, type VisualizeRequest } from './targets';
import { offscreen, offscreenTabPng } from './turn-hold';
import { keptTargets } from './versions';

type ExportRequest = Extract<VisualizeRequest, { action: 'export' }>;

export function createExportActions(
  ctx: Pick<VisualizeServiceContext, 'deps' | 'versions' | 'tabs' | 'panes' | 'holds'>
) {
  const { deps, versions } = ctx;

  /** The page an agent export renders: live `tab.panes`, or kept `version`'s
   *  snapshot (prepared for this render only; the tab's own view is untouched). */
  async function exportPanes(
    sessionId: string,
    tab: TabState,
    version: number | undefined
  ): Promise<VisualizePaneView[]> {
    if (version === undefined) return tab.panes;
    if (tab.inline) {
      const history = tab.inlineHistory ?? [];
      const found = history.find((candidate) => candidate.n === version);
      if (!found)
        throw noVersion(
          tab,
          version,
          history.map((candidate) => candidate.n)
        );
      return [await ctx.panes.inlinePaneFor(found.content)];
    }
    const list = versions?.list(sessionId, tab.id) ?? [];
    const found = list.find((candidate) => candidate.n === version);
    if (!found)
      throw noVersion(
        tab,
        version,
        list.map((candidate) => candidate.n)
      );
    return ctx.panes.preparePanes(keptTargets(found, tab.targets));
  }

  async function exportWork(request: ExportRequest, signal: AbortSignal, commit: () => void): Promise<VisualizeResult> {
    const { format, version } = request;
    const tab = ctx.tabs.findTab(request.sessionId, request.tab);
    if (tab.url) throw new Error(`tab ${tab.id} lives in the browser panel; capture it with the browser tool`);
    const rel = await resolveExportOutput(request.cwd, request.output, format);
    const panes = await exportPanes(request.sessionId, tab, version);
    const temporary = version !== undefined && tab.inline ? panes : null;
    const page = panes.length === 1 && panes[0].kind === 'html' ? panes[0] : null;
    if (format === 'pdf' && !page)
      throw new Error(`Save as PDF is for a single HTML page; tab ${tab.id} shows no such page (export png instead)`);
    if (version !== undefined && !page)
      throw new Error(`exporting a kept version needs a single HTML page; tab ${tab.id} version ${version} is not one`);
    let data: Buffer;
    let problemLines: string[] = [];
    let how: string;
    if (page) {
      const releaseTemporary = (): void => {
        signal.removeEventListener('abort', releaseTemporary);
        if (temporary) ctx.tabs.releasePanes(temporary);
      };
      try {
        if (temporary && signal.aborted) signal.throwIfAborted();
        if (!deps.renderExport) throw new Error('exporting to a file is unavailable');
        if (temporary) signal.addEventListener('abort', releaseTemporary, { once: true });
        ({ data, problems: problemLines } = await deps.renderExport(page, format, tab.allowNetwork === true, {
          roots: [request.cwd, ...problemRootsOf(tab)],
          signal,
        }));
        how = 'rendered off screen: the tab did not need to be on screen';
      } finally {
        releaseTemporary();
      }
    } else if (offscreen(ctx, request.sessionId, tab)) {
      // An agent turn leaves the panel alone (a verify-only tab is never
      // shown): drawn off screen instead.
      data = await offscreenTabPng(ctx, request.sessionId, tab, signal);
      how = tab.verify ? 'drawn off screen' : 'drawn off screen: the side panel shows the tab when this turn ends';
    } else {
      await ctx.tabs.display(request.sessionId, tab);
      data = await deps.capture(request.sessionId, view(tab));
      how = 'captured as the panel shows it';
    }
    commit();
    await writeExportFile(request.cwd, rel, data, { overwrite: request.overwrite });
    const text = exportedText(tab.id, version, rel, format, data, how);
    const problems = problemLines.length
      ? `\nPage problems during the render:\n${problemLines.map((line) => `- ${line}`).join('\n')}`
      : '';
    return {
      text: page ? `${text}${problems}` : withProblems(tab, text),
      tabs: [exportSummary(tab, request.cwd)],
      path: rel,
      ...(page ? {} : problemsOf(tab)),
    };
  }

  /** The file displayed pane `paneIndex` of `tab` shows (a kept version's as it was kept), copied to where the user
   *  chooses in the OS save dialog. */
  async function saveFile(
    sessionId: string,
    tab: TabState,
    pane: VisualizePaneView,
    paneIndex: number
  ): Promise<VisualizeCommandResult> {
    if (!deps.chooseExportPath) throw new Error('exporting to a file is unavailable');
    const file = shownLayout(tab, tab.shown?.targets ?? [], tab.targets)[paneIndex];
    if (tab.verify || !file) throw new Error(`tab ${tab.id} has no file in pane ${paneIndex}`);
    if (!file.path || (tab.missing && pane.version === undefined)) throw new TargetNotFoundError(file.target);
    const target = await deps.chooseExportPath({ sessionId, name: basename(file.path) });
    if (!target) return { canceled: true };
    await copyPaneFile(file, target);
    return { path: target };
  }

  return {
    /** The agent's `export`: tab (or one kept version of it) → PNG / PDF file
     *  inside the project. A single HTML page (file, inline html/chart) is
     *  rendered whole in a hidden window, so the tab need not be on screen;
     *  anything else falls back to `capture`'s view of the displayed tab.
     *  The whole request has one host deadline: when it passes, the hidden
     *  window is destroyed and nothing is written. Errors and results carry
     *  project-relative paths only. */
    exportToFile(request: ExportRequest): Promise<VisualizeResult> {
      return runWithExportDeadline(deps.exportDeadlineMs ?? EXPORT_DEADLINE_MS, request.cwd, (signal, commit) =>
        exportWork(request, signal, commit)
      );
    },

    /** The panel's Export menu: `project` saves inline content under
     *  design/mockups/ in the working directory; `png` / `pdf` and the pane's
     *  own `file` go through the OS save dialog (desktop window only; the
     *  remote path refuses them). */
    async exportTab(
      sessionId: string,
      tab: TabState,
      format: VisualizeExportFormat,
      paneIndex: number,
      /** Where a PNG/PDF goes instead of the save dialog (a paired device's
       *  download: a fresh temp file). */
      choosePath: VisualizeServiceDeps['chooseExportPath'] = deps.chooseExportPath,
      /** Set: draw without the desktop panel wherever a pane can be drawn so;
       *  `onPagesCut` hears of a document stacked from only its first pages. */
      offscreen?: { onPagesCut(included: number, total: number): void }
    ): Promise<VisualizeCommandResult> {
      const pane = displayedPanes(tab)[paneIndex];
      if (!pane) throw new Error(`tab ${tab.id} has no pane ${paneIndex}`);
      if (format === 'project') {
        if (!pane.inline)
          throw new Error('only inline content can be saved to the project; a file tab already is a project file');
        const saved = await saveInlineToProject(tab.cwd, pane.inline, tab.label);
        return { path: saved.rel, openable: saved.openable };
      }
      if (format === 'file') return saveFile(sessionId, tab, pane, paneIndex);
      if (!choosePath || !deps.exportBytes) throw new Error('exporting to a file is unavailable');
      if (format === 'pdf' && pane.kind !== 'html' && pane.kind !== 'pdf')
        throw new Error('Save as PDF is for HTML pages');
      const name = `${mockupSlug(pane.inline?.title ?? tab.label, pane.inline?.kind ?? 'visual')}.${format}`;
      const target = await choosePath({
        sessionId,
        name,
        startIn: { directory: join(tab.cwd, ...MOCKUPS_DIRECTORY.split('/')), fallback: tab.cwd },
      });
      if (!target) return { canceled: true };
      const files = offscreen
        ? shownLayout(tab, tab.shown?.targets ?? [], tab.targets).map((file) => file.path)
        : undefined;
      await writeFile(
        target,
        await deps.exportBytes(sessionId, view(tab), format, paneIndex, files, offscreen?.onPagesCut)
      );
      return { path: target };
    },
  };
}

export type ExportActions = ReturnType<typeof createExportActions>;
