import { writeFile } from 'node:fs/promises';

import { type ActStepOutcome, actOutcomeLines, actScriptStillRunning } from './act-steps';
import type { VisualizePaneText } from '../../shared/visualize';
import { visualizePageInspection } from '../../shared/visualize-inspect';
import type { VisualizeServiceContext } from './context';
import { readPaneSource } from './pane-source';
import { PROBLEM_SETTLE_ROUNDS } from './problem-tracker';
import { annotationLines, inspectionFindingsBlock, inspectionSections } from './result-text';
import { applyVisualizeAnnotationOp, visualizePaneMarks } from '../../shared/visualize-annotations';
import {
  currentAnnotations,
  displayedPanes,
  displaysMissingLive,
  problemRootsOf,
  problemsOf,
  shownLayout,
  summary,
  type TabState,
  type VisualizeInlineImage,
  type VisualizeResult,
  view,
  withProblems,
} from './tab-state';
import { resolveCaptureOutput, type VisualizeRequest } from './targets';
import { OFFSCREEN_VIEWPORT } from './export-render';
import { withDeadline } from './page-content';
import { heldTurn, offscreen, offscreenTabPng } from './turn-hold';

type ReadContext = Pick<
  VisualizeServiceContext,
  'deps' | 'sessions' | 'tabs' | 'problems' | 'publish' | 'holds' | 'panelSize'
>;

/** Longest an off-screen reading the agent asked for may take: the core gives its command up after 30 s, without a word
 *  of what took so long. */
const READING_LIMIT_MS = 25_000;

const readingOffscreen = <T>(tab: TabState, what: string, work: (signal: AbortSignal) => Promise<T>): Promise<T> =>
  withDeadline(
    tab.lifetime.signal,
    READING_LIMIT_MS,
    () =>
      new Error(
        `${what} did not finish within ${READING_LIMIT_MS / 1000} s: its page was still loading, or does not answer`
      ),
    work
  );

/** Max raw bytes for an inline capture image (~171 KiB base64, safely inside
 *  the 192 KiB host result budget / 256 KiB RPC frame cap and all API caps). */
export const MAX_INLINE_CAPTURE_BYTES = 128 * 1024;
const MAX_INLINE_CAPTURE_EDGE = 1568;

/** Encodes a captured PNG into an inline image within MAX_INLINE_CAPTURE_BYTES
 *  (downscaling and JPEG-compressing via Electron's nativeImage when needed). */
export async function encodeInlineCapture(png: Buffer): Promise<VisualizeInlineImage> {
  const electron = await import('electron').catch(() => null);
  const nativeImage = electron?.nativeImage;
  if (nativeImage) {
    let image = nativeImage.createFromBuffer(png);
    if (!image.isEmpty()) {
      const size = image.getSize();
      const longest = Math.max(size.width, size.height);
      if (longest <= MAX_INLINE_CAPTURE_EDGE && png.length <= MAX_INLINE_CAPTURE_BYTES) {
        return { mimeType: 'image/png', data: png.toString('base64') };
      }
      if (longest > MAX_INLINE_CAPTURE_EDGE) {
        image =
          size.width >= size.height
            ? image.resize({ width: MAX_INLINE_CAPTURE_EDGE, quality: 'good' })
            : image.resize({ height: MAX_INLINE_CAPTURE_EDGE, quality: 'good' });
        const resizedPng = image.toPNG();
        if (resizedPng.length <= MAX_INLINE_CAPTURE_BYTES) {
          return { mimeType: 'image/png', data: resizedPng.toString('base64') };
        }
      }
      for (const quality of [82, 70, 55]) {
        const jpeg = image.toJPEG(quality);
        if (jpeg.length <= MAX_INLINE_CAPTURE_BYTES) {
          return { mimeType: 'image/jpeg', data: jpeg.toString('base64') };
        }
      }
      const { width } = image.getSize();
      for (const targetWidth of [1280, 1024, 800, 640]) {
        if (width <= targetWidth) continue;
        const scaled = image.resize({ width: targetWidth, quality: 'good' });
        for (const quality of [75, 60, 45]) {
          const jpeg = scaled.toJPEG(quality);
          if (jpeg.length <= MAX_INLINE_CAPTURE_BYTES) {
            return { mimeType: 'image/jpeg', data: jpeg.toString('base64') };
          }
        }
      }
      throw new Error('captured image exceeds the inline size limit; pass input.output to save it to a file');
    }
  }
  if (png.length <= MAX_INLINE_CAPTURE_BYTES) {
    return { mimeType: 'image/png', data: png.toString('base64') };
  }
  throw new Error('captured image exceeds the inline size limit; pass input.output to save it to a file');
}

/** The size an off-screen read lays pages out at: an explicit `viewport`, else
 *  the side panel's last measured size, else the default (`panel`: whether the
 *  panel's size was used). */
function offscreenSize(
  ctx: Pick<ReadContext, 'panelSize'>,
  viewport: { width: number; height: number } | undefined
): { size: { width: number; height: number }; panel: boolean } {
  if (viewport) return { size: viewport, panel: false };
  const known = ctx.panelSize.current;
  return known ? { size: known, panel: true } : { size: OFFSCREEN_VIEWPORT, panel: false };
}

/** Marks elements of an HTML tab; the marks live in the tab state. */
async function annotateTab(
  ctx: ReadContext,
  request: Extract<VisualizeRequest, { action: 'annotate' }>
): Promise<VisualizeResult> {
  const tab = ctx.tabs.findTab(request.sessionId, request.tab);
  if (tab.url || !tab.panes.some((pane) => pane.kind === 'html')) {
    throw new Error(`annotate works on HTML tabs only; tab ${tab.id} shows no HTML page`);
  }
  if (tab.verify) throw new Error(`tab ${tab.id} was opened with verify and is never shown; marks need a shown tab`);
  if (displaysMissingLive(tab)) throw new Error(`tab ${tab.id}'s file is missing`);
  // During an agent turn the panel is left alone: the marks are kept in
  // the tab state and drawn when the turn's end shows the tab.
  const held = heldTurn(ctx, request.sessionId) !== null;
  if (!held) await ctx.tabs.display(request.sessionId, tab);
  // The marks live in the tab state: the desktop window draws them from
  // there (below), every paired device from the published state.
  const htmlPanes = displayedPanes(tab).flatMap((pane, index) => (pane.kind === 'html' ? [index] : []));
  let marks = applyVisualizeAnnotationOp(currentAnnotations(tab), request.op, htmlPanes);
  let results: Array<{ pane: string; result: import('./overlay-script').VisualizeOverlayResult }> | null = null;
  if (!held) {
    results = await ctx.deps.annotate(request.sessionId, view(tab), marks);
  } else if (marks.length > 0 && ctx.deps.annotateOffscreen) {
    const { size } = offscreenSize(ctx, undefined);
    const roots = [request.cwd, ...problemRootsOf(tab)];
    const { annotateOffscreen } = ctx.deps;
    results = await readingOffscreen(tab, `checking the marks of tab ${tab.id} off screen`, async (signal) => {
      const checked: Array<{ pane: string; result: import('./overlay-script').VisualizeOverlayResult }> = [];
      for (const index of htmlPanes) {
        const pane = displayedPanes(tab)[index];
        const paneMarks = visualizePaneMarks(marks, index);
        if (!pane || !paneMarks.length) continue;
        const read = await annotateOffscreen(pane, tab.allowNetwork === true, {
          marks: paneMarks,
          viewport: size,
          roots,
          signal,
        });
        checked.push({ pane: pane.label, result: read.result });
      }
      return checked;
    });
  }
  tab.lifetime.signal.throwIfAborted();
  // A selector the page's own parser refused is no mark anywhere.
  const invalid = new Set((results ?? []).flatMap(({ result }) => result.invalid));
  if (invalid.size) marks = marks.filter((mark) => !invalid.has(mark.selector));
  tab.annotations = { revision: tab.revision, marks };
  ctx.publish(request.sessionId);
  // Only a paired device shows the tab: it draws the marks; no counts here.
  const named = [...new Set(marks.map((mark) => (mark.label ? `${mark.selector} "${mark.label}"` : mark.selector)))];
  let lines: string[];
  if (results) {
    lines = annotationLines(results);
    if (held) lines.push('(checked off screen; drawn when the side panel shows the tab at the end of this turn)');
  } else if (held) {
    lines = [
      `${named.join('; ') || 'no marks'} (drawn when the side panel shows the tab at the end of this turn${marks.length ? '; not checked against the page' : ''})`,
    ];
  } else {
    lines = [
      `${named.join('; ') || 'no marks'} (drawn on the paired device showing the tab; not checked against the page here)`,
    ];
  }
  return {
    text: withProblems(tab, [`Annotations on tab ${tab.id} (cleared when the page reloads):`, ...lines].join('\n')),
    tabs: [summary(tab)],
    ...problemsOf(tab),
  };
}

/** Every HTML page of the tab read in a hidden window (an agent turn
 *  leaves the panel alone): the pages' inspections and load problems. */
async function readPagesOffscreen(
  { deps }: Pick<ReadContext, 'deps'>,
  cwd: string,
  tab: TabState,
  options: { viewport?: { width: number; height: number }; selector?: string; signal: AbortSignal }
): Promise<{ answers: Array<{ pane: string; result: unknown }>; problems: string[] }> {
  if (!deps.inspectOffscreen) throw new Error('reading a page off screen is unavailable here');
  const pages = displayedPanes(tab).filter((pane) => pane.kind === 'html');
  const answers: Array<{ pane: string; result: unknown }> = [];
  const problems: string[] = [];
  for (const pane of pages) {
    const read = await deps.inspectOffscreen(pane, tab.allowNetwork === true, {
      ...options,
      roots: [cwd, ...problemRootsOf(tab)],
    });
    answers.push({ pane: pane.label, result: read.result });
    problems.push(...read.problems.map((line) => (pages.length > 1 ? `${pane.label}: ${line}` : line)));
  }
  return { answers, problems };
}

const countInspectionFindings = (answers: ReadonlyArray<{ result: unknown }>): number =>
  answers.reduce((sum, { result }) => {
    const parsed = visualizePageInspection(result);
    return parsed && !('error' in parsed) ? sum + parsed.findingCount : sum;
  }, 0);

/** A tab checked without the panel (an agent turn leaves it alone): pages
 *  load in a hidden window (their load problems and layout findings), inline
 *  content renders off screen (a failed render is the problem). */
export async function checkTabOffscreen(
  ctx: Pick<ReadContext, 'deps' | 'panelSize'>,
  sessionId: string,
  cwd: string,
  tab: TabState,
  signal: AbortSignal
): Promise<{
  problems: string[];
  findings: number;
  findingsText: string;
  size: { width: number; height: number };
  panel: boolean;
}> {
  const { deps } = ctx;
  const { size, panel } = offscreenSize(ctx, undefined);
  const read = await readPagesOffscreen(ctx, cwd, tab, { viewport: size, signal });
  const problems = [...read.problems];
  const findings = countInspectionFindings(read.answers);
  const findingsText = inspectionFindingsBlock(read.answers);
  for (const pane of displayedPanes(tab)) {
    if (pane.kind !== 'inline' || !deps.exportBytes) continue;
    try {
      await deps.exportBytes(sessionId, { ...view(tab), panes: [pane] }, 'png', 0, [''], undefined, signal);
    } catch (error) {
      problems.push(`render failed: ${(error as Error).message}`);
    }
  }
  return { problems, findings, findingsText, size, panel };
}

/** Reads an HTML tab's elements and layout findings off screen, never
 *  resizing, scrolling or switching the visible panel. */
async function inspectTab(
  ctx: ReadContext,
  request: Extract<VisualizeRequest, { action: 'inspect' }>
): Promise<VisualizeResult> {
  const { deps } = ctx;
  const tab = ctx.tabs.findTab(request.sessionId, request.tab);
  if (tab.url) throw new Error(`tab ${tab.id} lives in the browser panel; read it with the browser tool`);
  if (displaysMissingLive(tab)) throw new Error(`tab ${tab.id}'s file is missing`);
  const panes = displayedPanes(tab);
  if (!panes.some((pane) => pane.kind === 'html')) {
    const staticKind = panes.find((pane) => pane.inline)?.inline?.kind;
    throw new Error(
      staticKind
        ? `inspect reads pages with a layout; tab ${tab.id} shows static ${staticKind} content, which has no elements to read (use capture to look at it)`
        : `inspect works on HTML tabs only; tab ${tab.id} shows no HTML page`
    );
  }
  if (!deps.inspectOffscreen) throw new Error('inspect is unavailable here');
  const { size, panel } = offscreenSize(ctx, request.viewport);
  const options = {
    viewport: size,
    ...(request.selector ? { selector: request.selector } : {}),
  };
  const read = await readingOffscreen(tab, `the off-screen inspection of tab ${tab.id}`, (signal) =>
    readPagesOffscreen(ctx, request.cwd, tab, { ...options, signal })
  );
  const problems = read.problems.length
    ? `\nPage problems while it loaded:\n${read.problems.map((line) => `- ${line}`).join('\n')}`
    : '';
  const held = heldTurn(ctx, request.sessionId) !== null;
  const suffix = held && !tab.verify ? ' (the side panel shows the tab when this turn ends)' : '';
  return {
    text: withProblems(
      tab,
      `Inspection of tab ${tab.id}, laid out off screen at ${panel ? "the side panel's width " : ''}${size.width}×${size.height}${suffix}:\n${inspectionSections(read.answers).join('\n\n')}${problems}`
    ),
    tabs: [summary(tab)],
    ...problemsOf(tab),
  };
}

/** Runs `act` steps in one HTML pane of a tab off screen in a freshly loaded
 *  page (never disturbing the visible panel); optionally captures the end state. */
async function actTab(
  ctx: ReadContext,
  request: Extract<VisualizeRequest, { action: 'act' }>
): Promise<VisualizeResult> {
  const { deps } = ctx;
  const tab = ctx.tabs.findTab(request.sessionId, request.tab);
  if (tab.url) throw new Error(`tab ${tab.id} lives in the browser panel; operate it with the browser tool`);
  const panes = displayedPanes(tab);
  const index = request.pane ?? panes.findIndex((pane) => pane.kind === 'html');
  const pane = panes[index];
  if (pane?.kind !== 'html') {
    if (request.pane === undefined) throw new Error(`act works on HTML pages only; tab ${tab.id} shows no HTML page`);
    if (pane) throw new Error(`pane ${index + 1} of tab ${tab.id} is not an HTML page`);
    throw new Error(`tab ${tab.id} has ${panes.length} pane${panes.length === 1 ? '' : 's'}, no pane ${index + 1}`);
  }
  if ((tab.missing && pane.version === undefined) || !pane.url) {
    throw new Error(`tab ${tab.id}'s file is missing`);
  }
  const output = request.output ? await resolveCaptureOutput(request.cwd, request.output, request.scratchDir) : null;
  const wantInline = !output && request.capture === true;
  const wantCapture = output !== null || wantInline;
  const total = request.steps.length;
  const head = (outcomes: ActStepOutcome[], where: string) => {
    const done = outcomes.filter((outcome) => outcome.ok).length;
    const named = panes.length > 1 ? ` (pane ${index + 1}, ${pane.label})` : '';
    return `Ran ${done === total ? `all ${total}` : `${done} of ${total}`} steps on tab ${tab.id}${named}${where} (input simulated in the page):`;
  };
  /** The capture line; none is taken while a timed-out script may still be
   *  changing the page, nor once the page left the address it was opened at. */
  const captured = (taken: boolean, outcomes: ActStepOutcome[]) => {
    if (!wantCapture) return [];
    const why = actScriptStillRunning(outcomes)
      ? 'the timed-out script may still be changing the page'
      : 'the page left the address it was opened at';
    if (output) {
      return taken ? [`Captured the final state to ${output}.`] : [`No final capture written to ${output}: ${why}.`];
    }
    return taken ? ['Captured the final state inline.'] : [`No final capture returned: ${why}.`];
  };
  if (!deps.actOffscreen) throw new Error('operating a page off screen is unavailable here');
  const { size, panel } = offscreenSize(ctx, request.viewport);
  const { signal } = tab.lifetime;
  const run = await deps
    .actOffscreen(pane, tab.allowNetwork === true, {
      steps: request.steps,
      viewport: size,
      roots: [request.cwd, ...problemRootsOf(tab)],
      capture: wantCapture,
      signal,
    })
    .finally(() => signal.throwIfAborted());
  const taken = Boolean(wantCapture && run.png && !actScriptStillRunning(run.outcomes));
  let image: VisualizeInlineImage | undefined;
  if (taken && run.png) {
    if (output) await writeFile(output, run.png);
    else image = await encodeInlineCapture(run.png);
  }
  const held = heldTurn(ctx, request.sessionId) !== null;
  const suffix = held && !tab.verify ? ' (the side panel shows the tab unchanged when this turn ends)' : '';
  const where = `, off screen in a freshly loaded page at ${panel ? "the side panel's size " : ''}${size.width}×${size.height}${suffix}`;
  const problems = run.problems.length
    ? [`Page problems while it ran:`, ...run.problems.map((line) => `- ${line}`)]
    : [];
  return {
    text: withProblems(
      tab,
      [
        head(run.outcomes, where),
        ...actOutcomeLines(run.outcomes, total),
        ...captured(taken, run.outcomes),
        ...problems,
      ].join('\n')
    ),
    tabs: [summary(tab)],
    ...(taken && output ? { path: output } : {}),
    ...(image ? { image } : {}),
    ...problemsOf(tab),
  };
}

export function createReadActions(ctx: ReadContext) {
  const { deps } = ctx;

  /** Layout findings on the displayed pages ('' when none or unreadable:
   *  `check` stays about runtime problems). */
  async function layoutFindingsBlock(sessionId: string, tab: TabState): Promise<string> {
    if (!deps.inspect || !displayedPanes(tab).some((pane) => pane.kind === 'html')) return '';
    try {
      const answers = await deps.inspect(sessionId, view(tab));
      return inspectionFindingsBlock(answers);
    } catch {
      return '';
    }
  }

  /** `check` during an agent turn (see `checkTabOffscreen`), or (`idle`) of a
   *  tab the user is not looking at outside one: then the problems its page
   *  already reported are listed apart from the fresh load's. */
  async function checkOffscreen(
    request: Extract<VisualizeRequest, { action: 'check' }>,
    tab: TabState,
    idle = false
  ): Promise<VisualizeResult> {
    const { problems, findingsText, size, panel } = await readingOffscreen(
      tab,
      `the off-screen check of tab ${tab.id}`,
      (signal) => checkTabOffscreen(ctx, request.sessionId, request.cwd, tab, signal)
    );
    const where = `checked off screen${panel ? ` at the side panel's width ${size.width}×${size.height}` : ''}${tab.verify || idle ? '' : '; the side panel shows the tab when this turn ends'}`;
    const text =
      (problems.length
        ? `Checked tab ${tab.id} (${where}). ${idle ? 'Page problems while it loaded off screen' : 'Page problems'}:\n${problems.map((line) => `- ${line}`).join('\n')}`
        : idle
          ? `No page problems while tab ${tab.id} loaded off screen (${where}).`
          : `No page problems on tab ${tab.id} (${where}).`) + (findingsText ? `\n${findingsText}` : '');
    if (!idle) return { text, tabs: [summary(tab)] };
    return { text: withProblems(tab, text), tabs: [summary(tab)], ...problemsOf(tab) };
  }

  return {
    annotate: (request: Extract<VisualizeRequest, { action: 'annotate' }>) => annotateTab(ctx, request),

    async capture(request: Extract<VisualizeRequest, { action: 'capture' }>): Promise<VisualizeResult> {
      const tab = ctx.tabs.findTab(request.sessionId, request.tab);
      if (tab.url) throw new Error(`tab ${tab.id} lives in the browser panel; capture it with the browser tool`);
      if (displaysMissingLive(tab)) throw new Error(`tab ${tab.id}'s file is missing`);
      const output = request.output ? await resolveCaptureOutput(request.cwd, request.output, request.scratchDir) : null;
      // During an agent turn the tab is drawn off screen, never shown.
      const held = offscreen(ctx, request.sessionId, tab);
      let drawn = '';
      if (held) drawn = `, drawn off screen${tab.verify ? '' : ' (the side panel shows the tab when this turn ends)'}`;
      let png: Buffer;
      if (held) {
        png = await readingOffscreen(tab, `drawing tab ${tab.id} off screen`, (signal) =>
          offscreenTabPng(ctx, request.sessionId, tab, signal)
        );
      } else {
        await ctx.tabs.display(request.sessionId, tab);
        png = await deps.capture(request.sessionId, view(tab));
      }
      if (output) {
        await writeFile(output, png);
        return {
          text: withProblems(tab, `Captured tab ${tab.id} to ${output}${drawn}.`),
          tabs: [summary(tab)],
          path: output,
          ...problemsOf(tab),
        };
      }
      const image = await encodeInlineCapture(png);
      return {
        text: withProblems(tab, `Captured tab ${tab.id}${drawn}.`),
        tabs: [summary(tab)],
        image,
        ...problemsOf(tab),
      };
    },

    async check(request: Extract<VisualizeRequest, { action: 'check' }>): Promise<VisualizeResult> {
      const tab = ctx.tabs.findTab(request.sessionId, request.tab);
      if (tab.url || !displayedPanes(tab).some((pane) => pane.kind === 'html' || pane.inline)) {
        throw new Error(`check works on HTML tabs only; tab ${tab.id} shows no HTML page`);
      }
      if (displaysMissingLive(tab)) throw new Error(`tab ${tab.id}'s file is missing`);
      if (offscreen(ctx, request.sessionId, tab)) return checkOffscreen(request, tab);
      // The user is looking at another tab: they stay on it.
      if (ctx.sessions.get(request.sessionId)?.active !== tab.id) return checkOffscreen(request, tab, true);
      await ctx.tabs.display(request.sessionId, tab);
      await ctx.problems.awaitInlineRender(tab);
      if (displayedPanes(tab).some((pane) => pane.kind === 'html'))
        await deps.ensureShown?.(request.sessionId, view(tab));
      await ctx.problems.settle(tab, PROBLEM_SETTLE_ROUNDS);
      const findings = await layoutFindingsBlock(request.sessionId, tab);
      return {
        text:
          (tab.problems.length ? withProblems(tab, `Checked tab ${tab.id}.`) : `No page problems on tab ${tab.id}.`) +
          (findings ? `\n${findings}` : ''),
        tabs: [summary(tab)],
        ...problemsOf(tab),
      };
    },

    inspect: (request: Extract<VisualizeRequest, { action: 'inspect' }>) => inspectTab(ctx, request),

    act: (request: Extract<VisualizeRequest, { action: 'act' }>) => actTab(ctx, request),

    /** The source text of displayed pane `index`: inline content as given, an
     *  HTML file as read now (a kept version from its snapshot), capped.
     *  During a turn it is of the tab as the session shows it, never of what
     *  the running turn has made of the tab since. */
    async paneText(sessionId: string, tabId: string, index: number): Promise<VisualizePaneText> {
      const shown = ctx.holds.get(sessionId)?.shown.host.tabs.find((candidate) => candidate.id === tabId);
      if (shown) {
        const pane = shown.panes[index];
        if (!pane) throw new Error(`tab ${shown.id} has no pane ${index}`);
        if (pane.inline) return { text: pane.inline.source, truncated: false };
        if (pane.kind !== 'html') throw new Error('only HTML pages and inline content have a source view');
        if ((shown.missing && pane.version === undefined) || !pane.path) {
          throw new Error(`tab ${shown.id}'s file is missing`);
        }
        return readPaneSource({ path: pane.path, root: pane.root ?? shown.cwd, target: pane.target });
      }
      const tab = ctx.tabs.findTab(sessionId, tabId);
      const pane = displayedPanes(tab)[index];
      if (!pane || tab.url) throw new Error(`tab ${tab.id} has no pane ${index}`);
      if (pane.inline) return { text: pane.inline.source, truncated: false };
      if (pane.kind !== 'html') throw new Error('only HTML pages and inline content have a source view');
      if (tab.missing && pane.version === undefined) throw new Error(`tab ${tab.id}'s file is missing`);
      const target = shownLayout(tab, tab.shown?.targets ?? [], tab.targets)[index];
      if (!target) throw new Error(`tab ${tab.id} has no pane ${index}`);
      if (!target.path) throw new Error(`tab ${tab.id}'s file is missing`);
      return readPaneSource(target);
    },

    /** The live file behind displayed pane `index`, for the OS to open: a
     *  kept version's pane names the file it was kept from. */
    paneFile(sessionId: string, tabId: string, index: number): string {
      const shown = ctx.holds.get(sessionId)?.shown.host.tabs.find((candidate) => candidate.id === tabId);
      const shownPane = shown?.panes[index];
      if (shown && (!shownPane?.path || shownPane.inline)) throw new Error(`tab ${tabId} has no file in pane ${index}`);
      if (shownPane && shownPane.version === undefined) return shownPane.path;
      const tab = ctx.tabs.findTab(sessionId, tabId);
      if (tab.verify) throw new Error(`tab ${tab.id} is not shown`);
      const live = shownPane
        ? tab.targets.find((target) => target.target === shownPane.target)
        : shownLayout(
            tab,
            (tab.shown?.targets ?? []).map((_, pane) => tab.targets[pane]),
            tab.targets
          )[index];
      if (tab.url || tab.inline || !live?.path) throw new Error(`tab ${tab.id} has no file in pane ${index}`);
      return live.path;
    },
  };
}
