import { MessagesSquare } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import type { DesktopSessionSummary } from '../../shared/contract';
import { projectIdentity, sessionProjectKey } from '../../shared/project-identity';
import { StepRing } from '../AgentTodoMark';
import { useHeldWorkingIds } from '../app-shell-session-title';
import { useConversationRuns } from '../conversation-run-store';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { HeadFigures, StateMark } from '../island-marks';
import { MxIcon } from '../MxIcon';
import { displayProjectTitle } from '../project-folder-label';
import { useSessionAttentionIndex } from '../session-attention-index';
import { readCachedSessionCatalog } from '../session-catalog-cache';
import { useSessionTitle } from '../session-glance-store';
import { SessionAttentionGlyph } from '../session-status-mark';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { requestOpenSession } from '../worktree-session-events';
import type { ComposerPanelProps } from './contract';
import { PanelNote, PanelRow, PanelRowList } from './others-list';
import './others.css';

const PROJECTS = ['projects'] as const;

/** Each conversation's row by id: the catalog as this device keeps it, then what the host pushes while the panel is open. */
function useCatalogRows(): ReadonlyMap<string, DesktopSessionSummary> {
  const [rows, setRows] = useState(() => new Map(readCachedSessionCatalog().map((row) => [row.id, row])));
  useEffect(
    () =>
      window.mixdogDesktop?.subscribeSessions?.((pushed) =>
        setRows((held) => new Map([...held, ...pushed.map((row) => [row.id, row] as const)]))
      ),
    []
  );
  return rows;
}

/** The name of the project a conversation belongs to in the Sessions list; '' without one. */
function useProjectNameOf(): (sessionId: string) => string {
  const rows = useCatalogRows();
  const { projects } = useSidebarReferences(window.mixdogDesktop, PROJECTS).values;
  return useMemo(() => {
    const names = new Map(projects.map((project) => [projectIdentity(project.path), project]));
    const keys = [...names.keys()];
    return (sessionId) => {
      const row = rows.get(sessionId);
      const project = row && names.get(sessionProjectKey(row, keys));
      return project ? displayProjectTitle(project) : '';
    };
  }, [projects, rows]);
}

type Need = 'needs-you' | 'asking' | '';

function ConversationRow({
  sessionId,
  need,
  project,
  readOnly,
  onOpen,
}: {
  sessionId: string;
  need: Need;
  project: string;
  readOnly: boolean;
  onOpen(sessionId: string): void;
}) {
  const title = useSessionTitle(sessionId, t('Untitled session'));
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
  const projectNameOf = useProjectNameOf();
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
              project={projectNameOf(id)}
              readOnly={readOnly}
              onOpen={open}
            />
          ))}
        </PanelRowList>
      )}
    </>
  );
}
