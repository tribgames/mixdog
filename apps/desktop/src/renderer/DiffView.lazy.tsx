import { DiffFile, DiffModeEnum, DiffView } from '@git-diff-view/react';
import '@git-diff-view/react/styles/diff-view.css';
import { type ComponentProps, useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import { createVersionedDiffHighlighter, sharedDiffHighlighter } from './shared-diff-lowlight';
import { ensureSharedLowlightLanguages } from './shared-lowlight-extra';

type DiffData = ComponentProps<typeof DiffView>['data'];
type DiffTheme = 'light' | 'dark';

const readDiffTheme = (): DiffTheme =>
  window.getComputedStyle(document.documentElement).colorScheme === 'light' ? 'light' : 'dark';

// Every diff on screen follows one theme read. The app writes `data-mixdog-theme` with the root's color-scheme
// (desktop-theme.ts applyDesktopTheme), so only that attribute is observed, not every inline style write.
let diffTheme: DiffTheme | null = null;
let diffThemeObserver: MutationObserver | null = null;
const diffThemeListeners = new Set<() => void>();

function subscribeDiffTheme(listener: () => void): () => void {
  diffThemeListeners.add(listener);
  if (!diffThemeObserver) {
    diffTheme = readDiffTheme();
    diffThemeObserver = new MutationObserver(() => {
      const next = readDiffTheme();
      if (next === diffTheme) return;
      diffTheme = next;
      for (const notify of diffThemeListeners) notify();
    });
    diffThemeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ['data-mixdog-theme'] });
  }
  return () => {
    diffThemeListeners.delete(listener);
    if (diffThemeListeners.size > 0) return;
    diffThemeObserver?.disconnect();
    diffThemeObserver = null;
    diffTheme = null;
  };
}

const getDiffTheme = (): DiffTheme => (diffThemeObserver && diffTheme) || readDiffTheme();

// The library renders every hunk header as an in-table row; surfaces that print `@@ … @@` themselves drop only those rows from the library's own parse.
// Both layouts are built: the library builds a missing one after mount anyway, with an extra re-render.
function hunkHeaderFreeFile(data: DiffData): DiffFile | null {
  try {
    const source = DiffFile.createInstance({
      oldFile: data?.oldFile,
      newFile: data?.newFile,
      hunks: data?.hunks ?? [],
    });
    source.initRaw();
    source.buildSplitDiffLines();
    source.buildUnifiedDiffLines();
    const bundle = source._getFullBundle();
    return DiffFile.createInstance({}, { ...bundle, splitHunkLines: {}, unifiedHunkLines: {} });
  } catch {
    return null;
  }
}

export default function LazyDiffView({
  data,
  mode,
  hideHunkHeader,
  highlight = false,
}: {
  data: DiffData;
  mode?: 'unified' | 'split';
  hideHunkHeader?: boolean;
  /** Syntax colours by the file name's language (opt-in per surface). */
  highlight?: boolean;
}) {
  const theme = useSyncExternalStore(subscribeDiffTheme, getDiffTheme, getDiffTheme);
  const [highlightVersion, setHighlightVersion] = useState(0);
  useEffect(() => {
    if (!highlight) return;
    let cancelled = false;
    void ensureSharedLowlightLanguages([
      { lang: data?.oldFile?.fileLang, fileName: data?.oldFile?.fileName },
      { lang: data?.newFile?.fileLang, fileName: data?.newFile?.fileName },
    ]).then((loaded) => {
      if (!cancelled && loaded) setHighlightVersion((version) => version + 1);
    });
    return () => {
      cancelled = true;
    };
  }, [highlight, data?.oldFile?.fileLang, data?.oldFile?.fileName, data?.newFile?.fileLang, data?.newFile?.fileName]);
  const activeHighlighter = useMemo(
    () => (highlightVersion === 0 ? sharedDiffHighlighter : createVersionedDiffHighlighter(highlightVersion)),
    [highlightVersion]
  );
  const headerFree = useMemo(() => (hideHunkHeader ? hunkHeaderFreeFile(data) : null), [data, hideHunkHeader]);
  const diffViewMode = mode === 'split' ? DiffModeEnum.Split : DiffModeEnum.Unified;
  return headerFree ? (
    <DiffView
      diffFile={headerFree}
      diffViewMode={diffViewMode}
      diffViewTheme={theme}
      diffViewWrap
      diffViewHighlight={highlight}
      diffViewFontSize={12}
      registerHighlighter={activeHighlighter}
    />
  ) : (
    <DiffView
      data={data}
      diffViewMode={diffViewMode}
      diffViewTheme={theme}
      diffViewWrap
      diffViewHighlight={highlight}
      diffViewFontSize={12}
      registerHighlighter={activeHighlighter}
    />
  );
}
