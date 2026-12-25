import { MessagesSquare } from 'lucide-react';
import { useMemo } from 'react';
import { projectIdentity, sessionProjectKey } from '../../shared/project-identity';
import { StepRing } from '../AgentTodoMark';
import { useListedSessions } from '../app-session-catalog';
import { useHeldWorkingIds } from '../app-shell-session-title';
import { useConversationRuns } from '../conversation-run-store';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { HeadFigures, StateMark } from '../island-marks';
import { MxIcon } from '../MxIcon';
import { displayProjectTitle } from '../project-folder-label';
import { useSessionAttentionIndex } from '../session-attention-index';
import { useSessionTitle } from '../session-glance-store';
import { SessionAttentionGlyph } from '../session-status-mark';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { requestOpenSession } from '../worktree-session-events';
import type { ComposerPanelProps } from './contract';
import { PanelNote, PanelRow, PanelRowList } from './others-list';
import './others.css';

const PROJECTS = ['projects'] as const;

/** The names of the Sessions list's projects by their identity. */
function useProjectNames(): ReadonlyMap<string, string> {
  const { projects } = useSidebarReferences(window.mixdogDesktop, PROJECTS).values;
  return useMemo(
    () => new Map(projects.map((project) => [projectIdentity(project.path), displayProjectTitle(project)])),
    [projects]
  );
}

/** The name of the project a conversation belongs to in the Sessions list; '' without one. */
function useProjectName(sessionId: string, names: ReadonlyMap<string, string>): string {
  return useListedSessions((rows) => {
    const row = rows.find((each) => each.id === sessionId);
    return (row && names.get(sessionProjectKey(row, [...names.keys()]))) ?? '';
  });
}

type Need = 'needs-you' | 'asking' | '';

function ConversationRow({
  sessionId,
  need,
  projectNames,
  readOnly,
  onOpen,
}: {
  sessionId: string;
  need: Need;
  projectNames: ReadonlyMap<string, string>;
  readOnly: boolean;
  onOpen(sessionId: string): void;
}) {
  const title = useSessionTitle(sessionId, t('Untitled session'));
  const project = useProjectName(sessionId, projectNames);
  let state = t('In progress');
  if (need) state = need === 'asking' ? t('Waiting for your answer') : t('Waiting for approval');
  return (
    <PanelRow
      sign={
        need ? (
          <SessionAttentionGlyph status={need} name={title} size={14} className="" />
        ) : (
          <StepRing fraction={0} glyph="active" />
        )
      }
      name={title}
      title={title}
      state={
        <>
          {project && (
            <>
              <span className="agent-row-steps">{project}</span>
              <span className="agent-row-meta-sep" aria-hidden="true">
                ·
              </span>
            </>
          )}
          <span className="agent-activity-elapsed" data-state={need ? 'needs-user' : 'running'}>
            {state}
          </span>
        </>
      }
      disabled={readOnly}
      onClick={() => onOpen(sessionId)}
    />
  );
}

/** The other conversations at work and those that wait for the user, these first. */
export default function OthersPanel({ sessionId, readOnly, close }: ComposerPanelProps) {
  const { listed, working } = useConversationRuns();
  const held = useHeldWorkingIds(working);
  const { needsUser, asking, waiting } = useSessionAttentionIndex();
  const projectNames = useProjectNames();
  const needOf = (id: string): Need => {
    if (!needsUser.has(id)) return '';
    return asking.has(id) ? 'asking' : 'needs-you';
  };
  const shown = [...listed].filter((id) => id !== sessionId && (needsUser.has(id) || held.has(id) || waiting.has(id)));
  const needing = shown.filter((id) => needsUser.has(id));
  const rows = [...needing, ...shown.filter((id) => !needsUser.has(id))];
  const open = (id: string) => {
    requestOpenSession(id);
    close();
  };
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <MessagesSquare size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Other conversations')}
            <HeadFigures
              count={rows.length}
              mark={
                needing.length > 0 ? (
                  <MxIcon name="warning" size={14} className="composer-island-attention" aria-hidden="true" />
                ) : (
                  <StateMark working />
                )
              }
            />
          </>
        }
        onClose={close}
      />
      {rows.length === 0 ? (
        <PanelNote>{t('No other conversation is in progress.')}</PanelNote>
      ) : (
        <PanelRowList label={t('Other conversations')}>
          {rows.map((id) => (
            <ConversationRow
              key={id}
              sessionId={id}
              need={needOf(id)}
              projectNames={projectNames}
              readOnly={readOnly}
              onOpen={open}
            />
          ))}
        </PanelRowList>
      )}
    </>
  );
}
