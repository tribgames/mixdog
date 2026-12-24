import { ChevronDown, GitBranch } from 'lucide-react';
import type { DesktopSessionWorkspace } from '../shared/contract';
import { useSessionDiffOpeners } from './ComposerDock';
import type { ComposerIslandFlash } from './ComposerIsland';
import { t } from './i18n';
import { showDesktopToast } from './notifications';
import { ProgressSpinner } from './ProgressSpinner';
import { useSessionJobs } from './session-jobs';
import { BranchIslandSegment } from './WorktreeIslandSegment';

const flashToast = (flash: ComposerIslandFlash) => showDesktopToast(flash.text, 'info');

/** The session panel's Branch row as a chip beside the model picker, while the panel hides its Info section. */
export function SessionBranchPicker({
  sessionId,
  reviewSessionId,
  workspace,
  projectPath,
  workBusy,
  onOpenSessionDiff,
}: {
  sessionId: string;
  reviewSessionId: string;
  workspace: DesktopSessionWorkspace | null;
  projectPath: string;
  /** A turn runs or a sent message waits: no branch switch. */
  workBusy: boolean;
  onOpenSessionDiff?: () => void;
}) {
  const { agentRows, shellCount } = useSessionJobs(sessionId, false);
  const { openChanges } = useSessionDiffOpeners(reviewSessionId, onOpenSessionDiff);
  return (
    <BranchIslandSegment
      chip
      sessionId={sessionId}
      workspace={workspace}
      projectPath={projectPath}
      locked={workBusy || shellCount > 0 || agentRows.some((row) => !row.finished)}
      onViewChanges={openChanges}
      onFlash={flashToast}
      renderTrigger={(button, view) => (
        <div className="composer-branch-context">
          <button {...button} type="button" className="branch-chip-trigger">
            {view.pending ? (
              <ProgressSpinner size={14} aria-hidden="true" />
            ) : (
              <GitBranch size={14} aria-hidden="true" />
            )}
            <span className="sr-only">{t('Branch')}</span>
            <span className="branch-chip-label">{view.branch}</span>
            <ChevronDown size={12} aria-hidden="true" />
          </button>
        </div>
      )}
    />
  );
}
