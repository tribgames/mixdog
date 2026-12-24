import { CircleCheck, CircleDashed, CircleX, GitPullRequest, type LucideIcon } from 'lucide-react';
import type { DesktopPullRequestChecks } from '../shared/contract';
import { type ComposerElementProps, ElementSegment } from './composer-element-parts';
import { lastTurnEndOf } from './composer-element-time';
import type { Snapshot } from './desktop-types';
import { t } from './i18n';
import { useBranchPullRequest } from './open-pull-requests';
import { checksState } from './pull-requests-model';
import { useSessionLaneSelector } from './session-lane-store';

interface ChecksFace {
  tone: 'success' | 'danger' | 'warning';
  icon: LucideIcon;
  word: string;
  full: string;
}

/** Null for a pull request that has no checks. */
function checksFace(checks: DesktopPullRequestChecks): ChecksFace | null {
  if (checks.total === 0) return null;
  switch (checksState(checks)) {
    case 'failing':
      return {
        tone: 'danger',
        icon: CircleX,
        word: t('Checks: Failed'),
        full: t('{{count}} checks failing', { count: checks.failing }),
      };
    case 'pending':
      return {
        tone: 'warning',
        icon: CircleDashed,
        word: t('Checks: Running'),
        full: t('{{count}} checks pending', { count: checks.pending }),
      };
    default:
      return { tone: 'success', icon: CircleCheck, word: t('Checks: Passed'), full: t('All checks passing') };
  }
}

/** The conversation's own checkout, '' when it works in the project's folder; null until its state is known. */
const workspaceFolder = (snapshot: Snapshot | null) =>
  !snapshot || snapshot.transcriptPreview ? null : (snapshot.workspace?.cwd ?? '');
const turnEndedAtOf = (snapshot: Snapshot | null) => Number(lastTurnEndOf(snapshot)?.at) || 0;

/** The pull request of the conversation's branch and how its checks stand; a click opens it on GitHub, as the Pull Requests
 *  view does where the app has no tab for it. */
export function PullElement({ compact, sessionId, projectPath }: ComposerElementProps) {
  const workspace = useSessionLaneSelector(sessionId, workspaceFolder);
  const cwd = sessionId && workspace === null ? '' : workspace || projectPath;
  const pull = useBranchPullRequest(cwd, useSessionLaneSelector(sessionId, turnEndedAtOf));
  if (!pull) return null;
  const checks = checksFace(pull.checks);
  const CompactIcon = checks?.icon ?? GitPullRequest;
  const title = t('Pull Request #{{number}}', { number: pull.number });
  return (
    <ElementSegment
      name="pull"
      compact={compact}
      title={`${title} · ${checks?.full ?? t('No checks reported')}`}
      icon={compact ? undefined : GitPullRequest}
      onClick={() => void window.mixdogDesktop?.openExternal?.(pull.url)?.catch(() => undefined)}
    >
      {compact && (
        <CompactIcon size={14} className="composer-island-seg-icon" data-tone={checks?.tone} aria-hidden="true" />
      )}
      <span className="composer-island-seg-count">#{pull.number}</span>
      {!compact && checks && (
        <span className="composer-element-words" data-tone={checks.tone}>
          {checks.word}
        </span>
      )}
    </ElementSegment>
  );
}
