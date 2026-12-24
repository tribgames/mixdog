import { ArrowLeft, FileDiff, Minus, Plus, X } from 'lucide-react';
import { DiffHeaderControls, useDiffViewState, type DiffViewState } from './diff-header-controls';
import { ChangeFileRow, FileDiffBody } from './inline-diff';
import { SideChipStrip } from './side-surface-strip';
import { fileBaseName } from './text-format';
import {
  startTransition,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';

import { splitGitPatchHunks, type GitPatchHunk } from '../shared/git-patch';
import { t } from './i18n';
import { isOutcomeUnknown } from '../shared/outcome-unknown';
import { ErrorNotice, rawNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { gitActionFailureText } from './source-control-action-failure';
import { beginBootSurface, reportBootSurfaceReady, reportBootSurfaceStage } from './boot-metrics';
import type { WorkspaceSelection } from './nav-types';
import { SCM_DIFF_STYLE_KEY, SESSION_DIFF_STYLE_KEY } from './desktop-types';
import { ProgressSpinner } from './ProgressSpinner';
import { createSingleFlightRefresh } from './git-diff-refresh';
import { createGitRefreshScheduler, watchGitRefreshEvidence } from './git-refresh-scheduler';
import { prefetchDiffView } from './lazy-widgets';
import { navigationKey } from './text-format';
import { fetchSessionDiffFilePatch } from './session-diff-cache';
import { sessionDiffPatchStats, sessionDiffPatchTooLarge, sessionDiffRowOverLineLimit } from './session-diff-model';
import { emptyStateHost } from './empty-state-host';

type GitDiffSelection = Extract<WorkspaceSelection, { kind: 'diff' }>;

function patchTooLargeToShow(patch: string): boolean {
  return sessionDiffPatchTooLarge(patch) || sessionDiffRowOverLineLimit(sessionDiffPatchStats(patch));
}

function diffSourceLabel(selection: GitDiffSelection): string {
  if (selection.source === 'session') return t('Session diff');
  if (selection.source === 'commit') {
    return t('Commit {{hash}}', { hash: String(selection.hash || '').slice(0, 8) });
  }
  return selection.source === 'staged' ? t('Staged Changes') : t('Working Tree Changes');
}

export function GitDiffPane({
  selection,
  active,
  onOpenFile,
  onClose,
  onReady,
  chrome,
  onBack,
  headerControlsExternal,
  viewState,
}: {
  /** The host mounts `DiffHeaderControls` itself: hide the in-pane header. */
  headerControlsExternal?: boolean;
  /** The host's Unified/Split state (the pane keeps its own otherwise). */
  viewState?: DiffViewState;
  /** 'side': the pane-dock host's single-strip chrome (no own header row). */
  chrome?: 'side';
  /** Side chrome in the stacked (narrow) layer: steps back to the list. */
  onBack?(): void;
  selection: GitDiffSelection;
  active: boolean;
  onOpenFile?(project: string, rel: string): void;
  /** Pane-dock host: the diff owns its close affordance
   *  because it has no Diff tab to close. */
  onClose?(): void;
  onReady?(): void;
}) {
  const api = window.mixdogDesktop;
  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  const metricKey = navigationKey(selection);
  beginBootSurface('diff', metricKey);
  reportBootSurfaceStage('diff', metricKey, 'module');
  const epoch = useRef(0);
  const activeRef = useRef(active);
  activeRef.current = active;
  const mountedRef = useRef(false);
  const loadOnceRef = useRef<() => Promise<void>>(async () => undefined);
  const [refreshQueue] = useState(() => createSingleFlightRefresh(() => loadOnceRef.current()));
  const [patch, setPatch] = useState<string | null>(null);
  const [error, setError] = useState<ScreenNotice>('');
  // Unified/Split persists per surface: the session dock's diff tab and the
  // Source Control diff tab remember their own choice.
  const styleKey = selection.source === 'session' ? SESSION_DIFF_STYLE_KEY : SCM_DIFF_STYLE_KEY;
  const ownViewState = useDiffViewState(styleKey);
  const view = viewState ?? ownViewState;
  const mode = view.viewMode;
  // The single selected file opens expanded; its row can fold the diff away.
  const [expanded, setExpanded] = useState(true);
  const [showAnyway, setShowAnyway] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: metricKey is the selection identity; a new file re-expands the diff and resets the large-diff override
  useEffect(() => {
    setExpanded(true);
    setShowAnyway(false);
  }, [metricKey]);
  // One renderer only: @git-diff-view rows with Stage/Unstage Hunk (Monaco "Editor" mode was dropped).
  const [busyHunk, setBusyHunk] = useState(-1);
  // biome-ignore lint/correctness/useExhaustiveDependencies: metricKey is the selection identity; readiness is reported once per selection
  useLayoutEffect(() => {
    onReadyRef.current?.();
  }, [metricKey]);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      epoch.current += 1;
    };
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `selection` is replaced as a whole on every change; `api` is the bridge object.
  const loadOnce = useCallback(async () => {
    if (!activeRef.current || !mountedRef.current) return;
    const request = epoch.current;
    setError('');
    const loadSelectionPatch = () => {
      // The session review diff is ONE patch for every file the session
      // touched; the pane shows the slice for `rel`, served from the shared
      // session-diff cache so opening a file never recomputes the whole diff.
      if (selection.source === 'session') return fetchSessionDiffFilePatch(String(selection.hash || ''), selection.rel);
      if (selection.source === 'commit') {
        return api?.gitShowDiff?.(selection.project, String(selection.hash || ''), selection.rel);
      }
      return api?.gitDiff?.(
        selection.project,
        selection.rel,
        selection.source === 'staged',
        selection.source === 'unstaged',
        selection.untracked === true
      );
    };
    try {
      const next = await loadSelectionPatch();
      if (request === epoch.current) {
        const nextPatch = next ?? '';
        startTransition(() => setPatch(nextPatch));
        if (nextPatch && !patchTooLargeToShow(nextPatch)) void prefetchDiffView().catch(() => undefined);
        reportBootSurfaceStage('diff', metricKey, 'data');
        reportBootSurfaceReady('diff', metricKey);
      }
    } catch (reason) {
      if (request === epoch.current) {
        setError(rawNotice(reason));
        setPatch('');
        reportBootSurfaceStage('diff', metricKey, 'data', 'error');
        reportBootSurfaceReady('diff', metricKey, 'error');
      }
    }
  }, [api, metricKey, selection]);
  loadOnceRef.current = loadOnce;
  const load = useCallback(() => refreshQueue.request(), [refreshQueue]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: metricKey is the selection identity; a new file drops the previous patch and in-flight loads
  useEffect(() => {
    epoch.current += 1;
    setPatch(null);
    setError('');
  }, [metricKey]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: metricKey encodes the selection (project included); the watcher restarts per selection
  useEffect(() => {
    if (!active) return undefined;
    if (selection.source === 'commit') {
      void load();
      return undefined;
    }
    return watchGitRefreshEvidence(
      selection.project,
      createGitRefreshScheduler(() => load())
    );
  }, [active, load, metricKey, selection.source]);
  // Hunk staging exists for the index/worktree sources only: a commit or a
  // session slice is read-only, so it renders as ONE continuous diff.
  const stageable = selection.source === 'staged' || selection.source === 'unstaged';
  const stats = useMemo(() => (patch ? sessionDiffPatchStats(patch) : { additions: 0, deletions: 0 }), [patch]);
  const tooLarge = useMemo(() => Boolean(patch && patchTooLargeToShow(patch)), [patch]);
  const collapsedForSize = tooLarge && !showAnyway;
  const hunks = useMemo(
    () => (patch && stageable && !collapsedForSize ? splitGitPatchHunks(patch) : []),
    [patch, stageable, collapsedForSize]
  );
  const applyHunk = async (hunk: GitPatchHunk, index: number) => {
    if (!api?.gitApplyPatch || busyHunk >= 0) return;
    setBusyHunk(index);
    setError('');
    try {
      await api.gitApplyPatch(selection.project, selection.rel, hunk.patch, selection.source === 'staged');
      await load();
      window.dispatchEvent(new Event('mixdog:git-changed'));
    } catch (reason) {
      setError(isOutcomeUnknown(reason) ? gitActionFailureText(reason) : rawNotice(reason));
    } finally {
      setBusyHunk(-1);
    }
  };

  const sourceLabel = diffSourceLabel(selection);
  const staged = selection.source === 'staged';
  const hunkLabel = staged ? t('Unstage') : t('Stage');
  const HunkGlyph = staged ? Minus : Plus;
  let body: ReactNode;
  if (patch === null) {
    body = (
      <p className="workspace-git-diff-state mx-empty-state" ref={emptyStateHost}>
        <ProgressSpinner size={16} /> {t('Loading diff…')}
      </p>
    );
  } else if (error) {
    body = <ErrorNotice {...screenNoticeProps(error)} alone />;
  } else if (!patch) {
    body = (
      <p className="workspace-git-diff-state mx-empty-state" ref={emptyStateHost}>
        {t('No textual differences.')}
      </p>
    );
  } else if (collapsedForSize) {
    body = (
      <p
        className="workspace-git-diff-state inline-diff-empty session-diff-too-large mx-empty-state"
        ref={emptyStateHost}
      >
        <span>
          {t('This diff is too large to display by default.')}
          {' · '}
          <button
            type="button"
            className="session-diff-open-in-editor"
            onClick={() => {
              void prefetchDiffView().catch(() => undefined);
              setShowAnyway(true);
            }}
          >
            {t('Show anyway')}
          </button>
          {onOpenFile && (
            <>
              {' · '}
              <button
                type="button"
                className="session-diff-open-in-editor"
                onClick={() => onOpenFile(selection.project, selection.rel)}
              >
                {t('Open in editor')}
              </button>
            </>
          )}
        </span>
      </p>
    );
  } else if (hunks.length === 0) {
    body = <FileDiffBody patch={patch} mode={mode} />;
  } else {
    body = (
      <div className="workspace-git-diff-hunks">
        {hunks.map((hunk, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: hunk headers can repeat; the position within one patch is the identity.
          <section className="workspace-git-diff-hunk" key={`${hunk.header}:${index}`}>
            <header>
              <code>{hunk.header}</code>
              <button
                type="button"
                disabled={busyHunk >= 0}
                aria-label={t('{{action}} hunk {{number}}', { action: hunkLabel, number: index + 1 })}
                onClick={() => void applyHunk(hunk, index)}
              >
                {busyHunk === index ? (
                  <ProgressSpinner size={14} aria-hidden="true" />
                ) : (
                  <HunkGlyph size={14} aria-hidden="true" />
                )}
                {t('{{action}} hunk', { action: hunkLabel })}
              </button>
            </header>
            {/* The section header above is the ONE place this hunk's
                `@@ … @@` line is printed; the body renders rows only. */}
            <FileDiffBody patch={hunk.patch} mode={mode} hideHunkHeader />
          </section>
        ))}
      </div>
    );
  }
  const fileList =
    patch === null || error || !patch ? (
      body
    ) : (
      <ul className="session-diff-files">
        <ChangeFileRow
          path={selection.rel}
          additions={stats.additions}
          deletions={stats.deletions}
          open={expanded}
          onToggle={() => setExpanded((open) => !open)}
          onOpenFile={onOpenFile && (() => onOpenFile(selection.project, selection.rel))}
        >
          {body}
        </ChangeFileRow>
      </ul>
    );
  const controls = (
    <DiffHeaderControls
      viewMode={view.viewMode}
      onViewModeChange={view.onViewModeChange}
      splitAvailable={view.splitAvailable}
    />
  );
  if (chrome === 'side') {
    // Side dock: the dock header names the surface; the shared strip carries
    // the file chip and the controls — no second header row. A host that
    // mounts the controls itself (headerControlsExternal) gets no strip.
    return (
      <div className="workspace-git-diff">
        {!headerControlsExternal && (
          <SideChipStrip
            label={t('Diff')}
            name={fileBaseName(selection.rel)}
            title={`${selection.rel}\n${sourceLabel}`}
            icon={FileDiff}
            leading={
              onBack && (
                <button
                  type="button"
                  className="browser-pane-nav-button"
                  aria-label={t('Back')}
                  data-tooltip={t('Back')}
                  onClick={onBack}
                >
                  <ArrowLeft size={16} aria-hidden="true" />
                </button>
              )
            }
          >
            {controls}
          </SideChipStrip>
        )}
        <div className="workspace-git-diff-body">{fileList}</div>
      </div>
    );
  }
  return (
    <div className="workspace-git-diff">
      {!headerControlsExternal && (
        <header className="workspace-git-diff-header">
          <b title={selection.rel}>{sourceLabel}</b>
          {controls}
          {onClose && (
            <button type="button" aria-label={t('Close diff')} data-tooltip={t('Close diff')} onClick={onClose}>
              <X size={14} aria-hidden="true" />
            </button>
          )}
        </header>
      )}
      <div className="workspace-git-diff-body">{fileList}</div>
    </div>
  );
}
