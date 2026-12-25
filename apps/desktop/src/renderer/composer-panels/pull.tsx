import { ExternalLink, GitPullRequest } from 'lucide-react';
import { type ReactNode, useRef } from 'react';
import type { DesktopPullRequestChecks, DesktopPullRequestEntry } from '../../shared/contract';
import { lastTurnEndOf } from '../composer-element-time';
import { useMinuteTick } from '../composer-routine-readout';
import type { Snapshot } from '../desktop-types';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { useBranchPullRequest } from '../open-pull-requests';
import { pullRequestStateLabel, relativeAge, reviewDecisionLabel } from '../pull-requests-model';
import { useSessionLaneSelector } from '../session-lane-store';
import { useSurfaceActive } from '../surface-activity';
import { openWebLinkInSystemBrowser } from '../web-link-open';
import type { ComposerPanelProps } from './contract';
import { usePanelArrows } from './others-list';
import './pull.css';

const workspaceFolder = (snapshot: Snapshot | null) =>
  !snapshot || snapshot.transcriptPreview ? null : (snapshot.workspace?.cwd ?? '');
const turnEndedAtOf = (snapshot: Snapshot | null) => Number(lastTurnEndOf(snapshot)?.at) || 0;

/** How many checks stand where: their names are not part of what is read. */
function ChecksFigures({ checks: { total, passing, pending, failing } }: { checks: DesktopPullRequestChecks }) {
  if (total === 0) return <small>{t('No checks reported')}</small>;
  return (
    <>
      {passing > 0 && <i>{t('Passed {{count}}', { count: passing })}</i>}{' '}
      {pending > 0 && <b>{t('Running {{count}}', { count: pending })}</b>}{' '}
      {failing > 0 && <em>{t('Failed {{count}}', { count: failing })}</em>}
    </>
  );
}

function PullRows({ pull, onOpen }: { pull: DesktopPullRequestEntry; onOpen?: () => void }) {
  const list = useRef<HTMLDivElement>(null);
  usePanelArrows(list);
  const age = relativeAge(pull.updatedAt);
  const line = (name: string, more: ReactNode, end: ReactNode) => (
    <button
      type="button"
      className="turn-review-files-row"
      title={t('Open on GitHub')}
      disabled={!onOpen}
      onClick={onOpen}
    >
      <span className="turn-review-files-path">
        <span className="turn-review-files-name">{name}</span>
        {more}
      </span>
      {end}
    </button>
  );
  return (
    <div className="composer-island-pbody turn-review-files-menu">
      <div ref={list} className="turn-review-files-list">
        {line(
          pull.title,
          null,
          <>
            <span className="diff-stats">{age && <small>{t('{{time}} ago', { time: age })}</small>}</span>
            <ExternalLink size={14} aria-hidden="true" />
          </>
        )}
        {line(
          pull.headRefName,
          <span className="turn-review-files-dir">
            {'\u00a0→ '}
            {pull.baseRefName}
          </span>,
          null
        )}
        {line(
          t('Checks'),
          null,
          <span className="diff-stats">
            <ChecksFigures checks={pull.checks} />
          </span>
        )}
        {pull.reviewDecision &&
          line(
            t('Review status'),
            null,
            <span className="diff-stats">
              <small>{reviewDecisionLabel(pull.reviewDecision)}</small>
            </span>
          )}
      </div>
    </div>
  );
}

/** The open pull request of the conversation's branch, as its element reads it. A row opens it on GitHub. */
export default function PullPanel({ sessionId, projectPath, readOnly, close }: ComposerPanelProps) {
  const workspace = useSessionLaneSelector(sessionId, workspaceFolder);
  const cwd = sessionId && workspace === null ? '' : workspace || projectPath;
  const pull = useBranchPullRequest(cwd, useSessionLaneSelector(sessionId, turnEndedAtOf));
  useMinuteTick(useSurfaceActive() && pull !== null);
  const open = () => {
    if (pull) openWebLinkInSystemBrowser(undefined, pull.url);
    close();
  };
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <GitPullRequest size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Pull request')}
            {pull && <span className="composer-island-head-count">#{pull.number}</span>}
          </>
        }
        meta={pull && pullRequestStateLabel(pull)}
        onClose={close}
      />
      {pull ? (
        <PullRows pull={pull} onOpen={readOnly ? undefined : open} />
      ) : (
        <div className="composer-island-pbody" role="status">
          {t('This branch has no open pull request.')}
        </div>
      )}
    </>
  );
}
