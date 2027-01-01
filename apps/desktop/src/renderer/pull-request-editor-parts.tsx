// Pull request editor parts: the detail loader and the three tab panels.
import { useCallback, useEffect, useRef, useState } from 'react';
import { MessageSquare } from 'lucide-react';
import type { DesktopPullRequestDetail } from '../shared/contract';
import { errorMessage } from './editor-pane-session-errors';
import { t } from './i18n';
import { GithubReviewForm } from './github/GithubReviewForm';
import { type PullRequestTarget, readPullRequestTarget, repositoryFromUrl } from './github/github-model';
import { ProgressSpinner } from './ProgressSpinner';
import { GitFileDiff } from './ReviewPane';
import { ScmPathText } from './ScmPathText';
import { ScmStatusIcon } from './ScmStatusIcon';
import {
  AuthorIcon,
  prFileStatusKind,
  relativeAge,
  reviewDecisionLabel,
  reviewDecisionTone,
  reviewerStateLabel,
  splitPrDiff,
} from './pull-requests-model';
import { emptyStateHost } from './empty-state-host';
import type { tabPanel } from './ui/segments';

/** By file, or that GitHub or the core gives none of this size. */
type PullRequestDiffs = Map<string, string> | 'too-large';

async function readDiffs(projectPath: string, number: number): Promise<PullRequestDiffs | undefined> {
  try {
    const diff = await window.mixdogDesktop?.ghPrDiff?.(projectPath, number);
    return diff === undefined ? undefined : splitPrDiff(diff);
  } catch (cause) {
    // The error code of GitHub's own answer, which gh prints with it, or the core's stop of gh's output.
    if (/\btoo_large\b|GitHub CLI output exceeded \d+ bytes/.test(errorMessage(cause))) return 'too-large';
    throw cause;
  }
}

/** The pull request's detail, its diffs and the checked-out branch, read again when `reload` is called or an action run
 *  through `run` succeeds: what stands stays until all of it is read. `target` is the commit that detail and those diffs are
 *  of, for a review or a merge: null while that is being read or could not be. */
export function usePullRequestDetail(projectPath: string, number: number, active: boolean) {
  const api = window.mixdogDesktop;
  const pullRequest = `${projectPath}:${number}`;
  const shownPullRequest = useRef('');
  const [detail, setDetail] = useState<DesktopPullRequestDetail | null>(null);
  const [detailError, setDetailError] = useState('');
  const [diffs, setDiffs] = useState<PullRequestDiffs | null>(null);
  const [target, setTarget] = useState<PullRequestTarget | null>(null);
  const [currentBranch, setCurrentBranch] = useState('');
  const [openFile, setOpenFile] = useState('');
  const [busy, setBusy] = useState('');
  const [refresh, setRefresh] = useState(0);
  const reload = useCallback(() => {
    setDetailError('');
    setRefresh((value) => value + 1);
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: api and refresh are deliberate triggers; a new api or a bumped refresh counter must reload the detail. diffs and detailError are those that stood as the read began.
  useEffect(() => {
    if (!projectPath || !number) return undefined;
    setTarget(null);
    const whole = shownPullRequest.current === pullRequest && diffs !== null;
    if (shownPullRequest.current !== pullRequest) {
      shownPullRequest.current = pullRequest;
      setDetail(null);
      setDetailError('');
      setDiffs(null);
      setOpenFile('');
    }
    if (!active) return undefined;
    let live = true;
    void api
      ?.gitBranches?.(projectPath)
      .then((branches) => {
        if (live) setCurrentBranch(branches.find((branch) => branch.current)?.name ?? '');
      })
      .catch(() => undefined);
    void (async () => {
      try {
        let head: PullRequestTarget | null = null;
        let apart = '';
        for (;;) {
          const read = await api?.ghPrView?.(projectPath, number);
          if (!live) return;
          if (!read) throw new Error(t('Something went wrong.'));
          if (!whole) setDetail(read);
          // An older core's detail names no commit: it is of the head read before it, where that is still the head after.
          const commit: string | undefined = read.headRefOid || head?.sha;
          const diff = commit ? await readDiffs(projectPath, number) : undefined;
          if (!live) return;
          head = await readPullRequestTarget(projectPath, number, repositoryFromUrl(read.url));
          if (!live) return;
          if (!head || (commit && diff === undefined)) throw new Error(t('Something went wrong.'));
          // The diff names no commit either: a push in between has all of it read again.
          if (diff === undefined || commit !== head.sha) {
            const commits = `${commit} ${head.sha}`;
            // Nothing was pushed since: GitHub's two answers do not agree, and would not on the next read either.
            if (commits === apart) throw new Error(t('Something went wrong.'));
            apart = commits;
            continue;
          }
          setDetail(read);
          setDiffs(diff);
          setTarget(head);
          // The error of an action taken during the read stays.
          setDetailError((error) => (error === detailError ? '' : error));
          return;
        }
      } catch (cause) {
        if (live) setDetailError(errorMessage(cause));
      }
    })();
    return () => {
      live = false;
    };
  }, [active, api, number, projectPath, refresh]);

  const run = useCallback(
    async (key: string, action: () => Promise<unknown> | undefined) => {
      setBusy(key);
      try {
        await action();
        reload();
      } catch (cause) {
        setDetailError(errorMessage(cause));
      } finally {
        setBusy('');
      }
    },
    [reload]
  );
  return { detail, detailError, diffs, target, currentBranch, openFile, setOpenFile, busy, run, reload };
}

type Panel = ReturnType<typeof tabPanel>;

export function PullRequestConversationPanel({
  panel,
  detail,
  projectPath,
  number,
  target,
  reload,
}: {
  panel: Panel;
  detail: DesktopPullRequestDetail;
  projectPath: string;
  number: number;
  target: PullRequestTarget | null;
  reload(): void;
}) {
  return (
    <div {...panel} className="dock-pr-panel dock-pr-conversation-panel">
      <section className="dock-pr-description">
        <header>
          <AuthorIcon login={detail.author} />
          <b>@{detail.author}</b>
          <span>{t('opened this pull request {{time}} ago', { time: relativeAge(detail.createdAt) })}</span>
        </header>
        <div className="dock-pr-body">{detail.body.trim() || t('No description provided.')}</div>
      </section>
      {detail.labels.length > 0 && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the label list is a named visual group; its tag and role are left unchanged.
        <div className="dock-pr-labels" aria-label={t('Labels')}>
          {detail.labels.map((label) => (
            <span key={label}>{label}</span>
          ))}
        </div>
      )}
      <section className="dock-pr-section">
        <header>
          <MessageSquare size={14} aria-hidden="true" />
          <b>{t('Conversation')}</b>
          <span>{detail.timeline.length}</span>
        </header>
        {detail.timeline.length > 0 ? (
          <div className="dock-pr-timeline">
            {detail.timeline.map((item, index) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: timeline entries are fetched in order and never reorder; createdAt alone can repeat.
              <article className="dock-pr-comment" key={`${item.createdAt}:${index}`}>
                <img src={`https://github.com/${encodeURIComponent(item.author)}.png?size=32`} alt="" />
                <div>
                  <header>
                    <b>{item.author}</b>
                    {item.state === 'APPROVED' && <em data-state="APPROVED">{t('approved')}</em>}
                    {item.state === 'CHANGES_REQUESTED' && (
                      <em data-state="CHANGES_REQUESTED">{t('requested changes')}</em>
                    )}
                    {item.state === 'COMMENTED' && <em>{t('commented')}</em>}
                    <i>{t('{{time}} ago', { time: relativeAge(item.createdAt) })}</i>
                  </header>
                  {item.body && <p>{item.body}</p>}
                </div>
              </article>
            ))}
          </div>
        ) : (
          <div className="dock-pr-empty-row mx-empty-state" ref={emptyStateHost}>
            {t('No conversation yet.')}
          </div>
        )}
      </section>
      {detail.state === 'OPEN' && (
        <GithubReviewForm
          key={`${projectPath}:${number}`}
          projectPath={projectPath}
          number={number}
          target={target}
          reload={reload}
        />
      )}
    </div>
  );
}

export function PullRequestChecksPanel({ panel, detail }: { panel: Panel; detail: DesktopPullRequestDetail }) {
  let checksTone: 'pending' | 'failing' | 'passing' = 'passing';
  if (detail.checks.pending > 0) checksTone = 'pending';
  else if (detail.checks.failing > 0) checksTone = 'failing';
  let checksLabel = t('All checks passing');
  if (detail.checks.total === 0) checksLabel = t('No checks reported');
  else if (detail.checks.failing > 0) checksLabel = t('{{count}} checks failing', { count: detail.checks.failing });
  else if (detail.checks.pending > 0) checksLabel = t('{{count}} checks pending', { count: detail.checks.pending });
  return (
    <div {...panel} className="dock-pr-panel dock-pr-checks-panel">
      <section className="dock-pr-check-card">
        <header>
          <span className="dock-pr-check-state" data-checks={checksTone} aria-hidden="true" />
          <div>
            <b>{checksLabel}</b>
            <small>
              {detail.checks.total > 0
                ? t('{{passing}} of {{total}} completed successfully', {
                    passing: detail.checks.passing,
                    total: detail.checks.total,
                  })
                : t('This pull request has no reported checks yet.')}
            </small>
          </div>
        </header>
        <div className="dock-pr-check-grid">
          <span>
            <b>{detail.checks.total}</b>
            <small>{t('Total')}</small>
          </span>
          <span>
            <b>{detail.checks.passing}</b>
            <small>{t('Passing')}</small>
          </span>
          <span>
            <b>{detail.checks.pending}</b>
            <small>{t('Pending')}</small>
          </span>
          <span>
            <b>{detail.checks.failing}</b>
            <small>{t('Failing')}</small>
          </span>
        </div>
      </section>
      <section className="dock-pr-section">
        <header>
          <b>{t('Reviewers')}</b>
          <span>{detail.reviewers.length}</span>
        </header>
        {detail.reviewers.length > 0 ? (
          <div className="dock-pr-reviewers">
            {detail.reviewers.map((reviewer) => (
              <span
                className="dock-pr-reviewer"
                data-state={reviewer.state}
                key={reviewer.login}
                title={reviewerStateLabel(reviewer.state)}
              >
                <img src={`https://github.com/${encodeURIComponent(reviewer.login)}.png?size=32`} alt="" />
                <span>
                  <b>{reviewer.login}</b>
                  <small>{reviewer.state.toLocaleLowerCase().replaceAll('_', ' ')}</small>
                </span>
              </span>
            ))}
          </div>
        ) : (
          <div className="dock-pr-empty-row mx-empty-state" ref={emptyStateHost}>
            {t('No reviewers requested.')}
          </div>
        )}
        {detail.reviewDecision && (
          <p className="dock-pr-review-decision" data-checks={reviewDecisionTone(detail.reviewDecision)}>
            {reviewDecisionLabel(detail.reviewDecision)}
          </p>
        )}
      </section>
    </div>
  );
}

export function PullRequestFilesPanel({
  panel,
  detail,
  diffs,
  reading,
  openFile,
  onOpenFile,
}: {
  panel: Panel;
  detail: DesktopPullRequestDetail;
  /** Null while not read: `reading` still, or failed. */
  diffs: PullRequestDiffs | null;
  reading: boolean;
  openFile: string;
  onOpenFile(path: string): void;
}) {
  const tooLarge = diffs === 'too-large';
  return (
    <div {...panel} className="dock-pr-files-panel">
      <header className="dock-pr-files-summary">
        <div>
          <b>{t('Files changed')}</b>
          <small>{t('{{count}} files', { count: detail.changedFiles })}</small>
        </div>
        <span>
          {detail.additions > 0 && <i>+{detail.additions}</i>}
          {detail.deletions > 0 && <em>-{detail.deletions}</em>}
        </span>
      </header>
      <section className="dock-pr-files" data-group="pr-files">
        {detail.files.map((file) => {
          const patch = tooLarge ? undefined : diffs?.get(file.path);
          const open = openFile === file.path;
          return (
            <section className="dock-scm-commit-file" data-open={open || undefined} key={file.path}>
              <button
                type="button"
                className="dock-scm-commit-file-row"
                aria-expanded={open}
                onClick={() => onOpenFile(open ? '' : file.path)}
              >
                {/* Same one-sentence path grammar as the dock's other two
          file lists. */}
                <ScmPathText path={file.path} title={file.path} />
                {/* Fixed right-aligned count column, same as the dock's
          commit-detail rows: the path keeps the rest of the width. */}
                <small className="dock-scm-commit-file-lines">
                  {file.additions > 0 && <i>+{file.additions}</i>}
                  {file.deletions > 0 && <em>-{file.deletions}</em>}
                </small>
                {/* ONE trailing control: the status icon, same grammar as the
          dock's other two file lists. */}
                <ScmStatusIcon kind={prFileStatusKind(patch)} size={12} />
              </button>
              {open && (
                <div className="dock-scm-commit-diff">
                  {patch && <GitFileDiff patch={patch} mode="unified" />}
                  {reading && (
                    <div className="diff-loading" role="status" aria-label={t('Rendering diff…')}>
                      <ProgressSpinner size={24} className="desktop-loading-spinner" aria-hidden="true" />
                    </div>
                  )}
                  {diffs && !patch && (
                    <p className="mx-empty-state" ref={emptyStateHost}>
                      {tooLarge ? t('This diff is too large to display here.') : t('No textual diff.')}
                    </p>
                  )}
                </div>
              )}
            </section>
          );
        })}
        {detail.files.length === 0 && (
          <div className="dock-pr-empty-row mx-empty-state" ref={emptyStateHost}>
            {t('0 changed files')}
          </div>
        )}
      </section>
    </div>
  );
}
