import { Check, Folder, FolderX, type LucideIcon, Plus, Search, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { fileErrorCode, PROJECT_UNAVAILABLE } from '../../shared/file-error-codes';
import { projectIdentity, sessionProjectKey } from '../../shared/project-identity';
import { showLocalizedErrorToast } from '../desktop-toasts';
import type { Snapshot } from '../desktop-types';
import { t } from '../i18n';
import { IslandPanelFoot, IslandPanelHead } from '../IslandPanelFoot';
import { ProgressSpinner } from '../ProgressSpinner';
import { displayProjectTitle } from '../project-folder-label';
import { defaultSessionLaneStore, useSessionLaneSelector } from '../session-lane-store';
import { sessionProjectMove } from '../session-project-move';
import { useSidebarReferences } from '../sidebar-reference-cache';
import type { ComposerPanelProps } from './contract';
import { usePanelArrows } from './others-list';
import { openProjectAdd } from './project-add';
import './project.css';

const PROJECTS = ['projects'] as const;
const workspaceOf = (snapshot: Snapshot | null) => snapshot?.workspace;

/** `path` is '' for no project. */
interface Choice {
  path: string;
  name: string;
}

/** Why the project's folder cannot be used, asked once as the panel opens; '' while it can. */
function useFolderGone(path: string, readOnly: boolean): string {
  const [answer, setAnswer] = useState<{ path: string; code: string | undefined } | null>(null);
  useEffect(() => {
    if (!path || readOnly) return undefined;
    let shown = true;
    window.mixdogDesktop.listProjectDir?.(path, '').catch((error: unknown) => {
      if (shown) setAnswer({ path, code: fileErrorCode(error) });
    });
    return () => {
      shown = false;
    };
  }, [path, readOnly]);
  if (answer?.path !== path) return '';
  if (answer.code === 'ENOENT') return t('The project folder no longer exists.');
  return answer.code === PROJECT_UNAVAILABLE ? t('This project is no longer available.') : '';
}

/** A pick moves the conversation. The core keeps a move asked for during a turn until the turn's end. */
function useProjectMove(sessionId: string) {
  const [moving, setMoving] = useState<string | null>(null);
  // Two presses in one frame both see the state of before the first.
  const inFlight = useRef(false);
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);
  const { pending, failed } = sessionProjectMove(useSessionLaneSelector(sessionId, workspaceOf));
  const target = pending ? projectIdentity(pending.projectPath) : null;
  return {
    /** Where a move is asked for and not answered yet; null for none. */
    moving,
    /** The project that waits for the turn's end, as projectIdentity has it. An idle conversation's move is published as
     *  one that waits too, until its call answers. */
    waiting: moving !== null && projectIdentity(moving) === target ? null : target,
    failed: pending ? '' : (failed?.message ?? ''),
    async move(path: string, onMoved?: () => void) {
      if (inFlight.current) return;
      inFlight.current = true;
      setMoving(path);
      try {
        await window.mixdogDesktop.setSessionProject?.(sessionId, path);
        if (open.current && !defaultSessionLaneStore.get(sessionId)?.busy) onMoved?.();
      } catch (reason) {
        showLocalizedErrorToast(reason);
      } finally {
        inFlight.current = false;
        setMoving(null);
      }
    },
  };
}

function ChoiceRow({
  icon: Icon,
  name,
  current = false,
  moving = false,
  waiting = false,
  disabled,
  onPick,
}: {
  icon: LucideIcon;
  name: string;
  current?: boolean;
  moving?: boolean;
  waiting?: boolean;
  disabled: boolean;
  onPick(): void;
}) {
  return (
    <button
      type="button"
      className="branch-menu-item"
      data-mark={current ? 'current' : undefined}
      data-pending={moving || undefined}
      aria-current={current || undefined}
      aria-disabled={disabled || undefined}
      onClick={() => {
        if (!disabled) onPick();
      }}
    >
      {moving ? <ProgressSpinner size={14} aria-hidden="true" /> : <Icon size={14} aria-hidden="true" />}
      <span>{name}</span>
      {waiting && <small>{t('Moves after this turn')}</small>}
      {current && <Check size={14} className="branch-menu-check" aria-hidden="true" />}
    </button>
  );
}

/** The conversation's project, as the session panel's Project row chooses it. */
export default function ProjectPanel({ sessionId, projectPath, projectLabel, readOnly, close }: ComposerPanelProps) {
  const [query, setQuery] = useState('');
  const [height, setHeight] = useState<number>();
  const body = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  usePanelArrows(body);
  const { values, loading } = useSidebarReferences(window.mixdogDesktop, PROJECTS);
  const { projects } = values;
  const workspace = useSessionLaneSelector(sessionId, workspaceOf);
  const { moving, waiting, failed, move } = useProjectMove(sessionId);

  const none: Choice = { path: '', name: t('No project') };
  const choices: Choice[] = projects.map((project) => ({ path: project.path, name: displayProjectTitle(project) }));
  const keys = choices.map(({ path }) => projectIdentity(path));
  const own = keys.indexOf(sessionProjectKey({ projectPath, workspace }, keys));
  const unlisted = projectLabel ? { path: projectPath, name: projectLabel } : none;
  const current = choices[own] ?? unlisted;
  const others = choices.filter((choice) => choice !== current);
  const gone = useFolderGone(loading ? '' : current.path, readOnly);

  const find = query.trim().toLocaleLowerCase();
  const found = (name: string) => name.toLocaleLowerCase().includes(find);
  const fixed = readOnly || !sessionId;
  const locked = fixed || moving !== null;
  const rowOf = (choice: Choice) => (
    <ChoiceRow
      key={choice.path}
      icon={choice.path ? Folder : FolderX}
      name={choice.name}
      moving={moving === choice.path}
      waiting={waiting === projectIdentity(choice.path)}
      disabled={locked}
      onPick={() => void move(choice.path, close)}
    />
  );
  const newProject = t('New project…');
  const rows = [
    found(current.name) && (
      <ChoiceRow
        key="current"
        icon={current.path ? Folder : FolderX}
        name={current.name}
        current
        disabled={fixed}
        onPick={close}
      />
    ),
    !find && others.length > 0 && (
      <h3 className="branch-menu-label" data-group="other" key="label">
        <span className="branch-menu-group-name">{t('Other projects')}</span>
        <span className="branch-menu-group-count">{others.length}</span>
      </h3>
    ),
    ...others.filter(({ name }) => found(name)).map(rowOf),
    current !== none && found(none.name) && rowOf(none),
    found(newProject) && (
      <ChoiceRow
        key="new"
        icon={Plus}
        name={newProject}
        disabled={locked}
        onPick={() => {
          close();
          void openProjectAdd(projects, (path) => void move(path)).catch((reason) => showLocalizedErrorToast(reason));
        }}
      />
    ),
  ].filter(Boolean);

  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <Folder size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Project')}
          </>
        }
        meta={current.name}
        onClose={close}
      />
      <div ref={body} className="composer-island-pbody composer-island-branch-panel">
        <div className="branch-menu-body">
          <div className="schedules-search branch-menu-search-frame">
            <Search size={14} aria-hidden="true" />
            <input
              type="search"
              className="branch-menu-search"
              value={query}
              aria-label={t('Search projects')}
              placeholder={t('Search projects')}
              onChange={(event) => {
                // The panel grows up from the composer: at its first height, the search stays under the caret.
                if (!query) setHeight(list.current?.offsetHeight);
                setQuery(event.currentTarget.value);
              }}
            />
          </div>
          {[gone, failed].filter(Boolean).map((notice) => (
            <p key={notice} className="branch-menu-notice" role="status">
              {notice}
            </p>
          ))}
          <div ref={list} className="branch-menu-list" style={find ? { height } : undefined}>
            {rows.length > 0 ? rows : <p className="branch-menu-empty">{t('No results')}</p>}
          </div>
        </div>
      </div>
      <IslandPanelFoot
        end={
          waiting !== null && (
            <button
              type="button"
              className="composer-island-button"
              disabled={locked}
              // The conversation's own project again drops the move that waits.
              onClick={() => void move(current.path)}
            >
              <X size={14} aria-hidden="true" />
              <span>{t('Cancel move')}</span>
            </button>
          )
        }
      >
        {current.path && (
          <span className="composer-island-foot-meta" title={current.path}>
            {current.path}
          </span>
        )}
      </IslandPanelFoot>
    </>
  );
}
