import { lazy, type ComponentProps } from 'react';

import { deferredModule } from './deferred-module';
import { preloadMarkdownBody } from './markdown-body-loader';
import type { WorkspaceSelection } from './nav-types';
import { loadMonacoLocale } from './monaco-locale';
import { isNativeDesktopWindow } from './remote-ui-projection';
import { loadStudioViewModule } from './studio-loader';

const importDiffView = () => import('./DiffView.lazy');
const importTerminalPane = () => import('./TerminalPane');
const importBrowserPane = () => import('./BrowserPane.lazy');

/** The Monaco editor pane chunk. Once loaded (the idle lane, or an open), ReadyEditorPane renders it synchronously
 *  instead of through a Suspense placeholder. */
export const editorPaneModule = deferredModule(async () => {
  await loadMonacoLocale();
  return import('./EditorPane.lazy');
});
export type EditorPaneProps = ComponentProps<typeof import('./EditorPane.lazy')['default']>;
const importEditorPane = () => editorPaneModule.load();

// React.lazy suspends its first render even when the chunk is in, and the Suspense reveal is
// throttled ~300ms behind the fallback; a loaded deferred module renders synchronously instead.
export const terminalPaneModule = deferredModule(importTerminalPane);
export const browserPaneModule = deferredModule(importBrowserPane);

export const DiffView = lazy(importDiffView);
export const TerminalPane = lazy(() => terminalPaneModule.load());
export const BrowserPane = lazy(() => browserPaneModule.load());
/** Read-only Markdown preview of a side-dock "Open Preview to the Side" tab. */
export const SideMarkdownPreview = lazy(async () => {
  await loadMonacoLocale();
  return import('./editor-side-markdown-preview');
});

export async function disposeTerminalPane(id: string): Promise<void> {
  const module = await terminalPaneModule.load();
  await module.disposeTerminalPane(id);
}

export async function clearTerminalPane(id: string): Promise<void> {
  const module = await terminalPaneModule.load();
  module.clearTerminal(id);
}

/** One shared in-flight import per chunk; a failed import clears itself so the
 *  next call retries. */
function createChunkPrefetch(load: () => Promise<unknown>) {
  let pending: Promise<unknown> | null = null;
  return {
    started: () => pending !== null,
    reset: () => {
      pending = null;
    },
    run(): Promise<unknown> {
      pending ||= load().catch((error) => {
        pending = null;
        throw error;
      });
      return pending;
    },
  };
}
const diffPrefetch = createChunkPrefetch(importDiffView);
const terminalPrefetch = createChunkPrefetch(() => terminalPaneModule.load());
const browserPrefetch = createChunkPrefetch(() => browserPaneModule.load());
// A README opens as rendered Markdown, which waits on the Markdown renderer
// and its parser chunk; a failed Markdown warm-up never fails the editor's.
const warmMarkdownPreview = () =>
  preloadMarkdownBody()
    .then(() => import('./markdown-worker-client'))
    .then((client) => client.preloadSyncMarkdownParser())
    .catch(() => undefined);
const editorPrefetch = createChunkPrefetch(() => Promise.all([importEditorPane(), warmMarkdownPreview()]));
export const prefetchDiffView = (): Promise<unknown> => diffPrefetch.run();
export const prefetchTerminalPane = (): Promise<unknown> => terminalPrefetch.run();
export const prefetchBrowserPane = (): Promise<unknown> => browserPrefetch.run();
export const prefetchEditorPane = (): Promise<unknown> => editorPrefetch.run();
const prefetchStudioView = (): Promise<unknown> => loadStudioViewModule();
const SURFACE_PREFETCH: Partial<Record<WorkspaceSelection['kind'], () => Promise<unknown>>> = {
  file: prefetchEditorPane,
  diff: prefetchDiffView,
  terminal: prefetchTerminalPane,
  browser: prefetchBrowserPane,
  studio: prefetchStudioView,
};

/** Starts the chunk a selection is about to need, without waiting for it; a phone calls it on touch-down, having no
 *  hover or focus. On `hover` (or focus) a file's editor is only downloaded: it is evaluated on activation. */
export function prefetchSurfaceForSelection(selection: WorkspaceSelection, hover = false): void {
  if (hover && selection.kind === 'file') {
    scheduleEditorPanePrefetch();
    return;
  }
  void SURFACE_PREFETCH[selection.kind]?.().catch(() => undefined);
}

type EditorIntentHost = typeof window & {
  requestIdleCallback?: (callback: () => void, options?: { timeout: number }) => number;
  cancelIdleCallback?: (handle: number) => void;
  __mixdogWindowShown?: boolean;
  __mixdogDesktopRevealed?: boolean;
};
let editorIntentFetched = false;
let cancelEditorIntent: (() => void) | null = null;
const EDITOR_INTENT_QUIET_MS = 150;
/** How an editor intent downloads the editor's chunks. The boot lane hands it in (`setEditorChunkFetch`): the file lists
 *  are a build-time module, which this module, imported across the renderer, does not pull in. Until then, as on the
 *  dev server, nothing is downloaded. */
let fetchEditorChunks = (): Promise<void> => Promise.resolve();

export function setEditorChunkFetch(fetch: () => Promise<void>): void {
  fetchEditorChunks = fetch;
}

/** Downloads the editor chunks on hover or focus of a file, once the first frame and the boot reveal have happened;
 *  evaluating them waits for an open (`prefetchEditorPane`). */
export function scheduleEditorPanePrefetch(): void {
  if (editorIntentFetched || cancelEditorIntent || editorPaneModule.peek() || typeof window === 'undefined') return;
  const host = window as EditorIntentHost;
  if (host.__mixdogDesktopRevealed !== true) return;
  const nativeWindow = isNativeDesktopWindow();
  if (nativeWindow && host.__mixdogWindowShown !== true) return;
  const start = () => {
    cancelEditorIntent = null;
    editorIntentFetched = true;
    void fetchEditorChunks();
  };
  const quiet = window.setTimeout(() => {
    if (typeof host.requestIdleCallback === 'function') {
      const idle = host.requestIdleCallback(start, { timeout: 1_000 });
      cancelEditorIntent = () => host.cancelIdleCallback?.(idle);
    } else {
      const next = window.setTimeout(start, 0);
      cancelEditorIntent = () => window.clearTimeout(next);
    }
  }, EDITOR_INTENT_QUIET_MS);
  cancelEditorIntent = () => window.clearTimeout(quiet);
}

/** The pointer left before the download started: it does not start. */
export function cancelEditorPanePrefetch(): void {
  cancelEditorIntent?.();
  cancelEditorIntent = null;
}

/** Test seam: what an editor intent downloads, and a fresh intent and editor load state. */
export function _setEditorChunkFetchForTest(fetch: () => Promise<void>): void {
  cancelEditorPanePrefetch();
  editorIntentFetched = false;
  editorPrefetch.reset();
  setEditorChunkFetch(fetch);
}
