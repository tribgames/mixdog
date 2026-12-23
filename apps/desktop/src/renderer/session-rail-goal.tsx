// The session panel's Goal and To-do categories, on the island's goal model.
import { Check, ChevronDown, ChevronRight, Pause, Pencil, Play, Square, X } from 'lucide-react';
import { Fragment, type ReactNode, useEffect, useRef, useState } from 'react';
import { CapabilityIcon } from './CapabilityIcon';
import { ComposerGoalDialog } from './ComposerGoalDialog';
import { ErrorNotice } from './ErrorNotice';
import type { GoalSnapshot } from './desktop-types';
import { t } from './i18n';
import { goalDrawerElapsedLabel, todoStateKind } from './session-goal-presentation';
import type { useSessionRailFolds } from './session-rail-folds';
import { RailFold, RailSection } from './session-rail-parts';
import { useSurfaceActive } from './surface-activity';
import {
  GoalClock,
  GoalRing,
  phaseName,
  TodoGlyph,
  type TodoItem,
  todoDoneLabel,
  todoRemainingSplit,
  todoTaskGroups,
  type useSessionGoal,
} from './SessionGoalIsland';

type GoalModel = ReturnType<typeof useSessionGoal>;
type Folds = ReturnType<typeof useSessionRailFolds>;

function GoalState({ model }: { model: GoalModel }) {
  return (
    <>
      <span className="session-rail-goal-state" data-state={model.kind}>
        {model.kind === 'complete' ? <Check size={12} aria-hidden="true" /> : <span aria-hidden="true" />}
        {model.stateLabel}
      </span>
      {model.goal && (
        <GoalClock goal={model.goal}>
          {(clock, goal) => (
            <span className="session-rail-goal-elapsed">
              <span aria-hidden="true">·</span>
              {t('{{time}} elapsed', { time: goalDrawerElapsedLabel(goal, clock) })}
            </span>
          )}
        </GoalClock>
      )}
    </>
  );
}

export function GoalSection({ model, open, onToggle }: { model: GoalModel; open: boolean; onToggle(): void }) {
  const { goal, pending, error, terminal, active, exhausted, title, objective } = model;
  const [detail, setDetail] = useState(false);
  const [editing, setEditing] = useState<GoalSnapshot | null>(null);
  const [confirmStop, setConfirmStop] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const actions = useRef<HTMLDivElement>(null);
  const cancelStop = useRef<HTMLButtonElement>(null);
  const stopButton = useRef<HTMLButtonElement | null>(null);
  // The control that opened the edit dialog (Edit, or Resume past the time budget) takes focus back.
  const editOpener = useRef<HTMLButtonElement | null>(null);
  const goalId = goal?.id;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the goal's id is the reset trigger
  useEffect(() => {
    setDetail(false);
    setEditing(null);
    setConfirmStop(false);
  }, [goalId]);
  // The edit dialog is a layer over the pane: it closes with the panel's surface (a dock covering the panel), as the
  // panel's other popups do.
  const surfaceActive = useSurfaceActive();
  const editingShown = surfaceActive ? editing : null;
  useEffect(() => {
    if (!surfaceActive) setEditing(null);
  }, [surfaceActive]);
  // As the island's stop confirmation: Cancel takes focus, and leaving it hands
  // focus back to Stop (or, once stopped, to Dismiss).
  const confirming = confirmStop && !terminal;
  const wasConfirming = useRef(false);
  useEffect(() => {
    if (confirming) cancelStop.current?.focus();
    else if (wasConfirming.current) {
      (stopButton.current ?? actions.current?.querySelector<HTMLButtonElement>('button'))?.focus();
    }
    wasConfirming.current = confirming;
  }, [confirming]);
  if (!goal) return null;
  // Without a distinct short title the objective is the title itself.
  const showObjective = Boolean(objective) && Boolean(goal.title) && title !== objective;
  // In place of a title cut from it, the row reads the objective to its own end, and unfolds to the whole of it.
  const cutObjective = showObjective && model.cutObjective;
  const iconButton = (
    label: string,
    Icon: typeof Pause,
    onClick: (button: HTMLButtonElement) => void,
    { danger = false, ref }: { danger?: boolean; ref?: (button: HTMLButtonElement | null) => void } = {}
  ) => (
    <button
      ref={ref}
      type="button"
      className="session-rail-icon"
      data-primary={Icon === Play || Icon === Pause || undefined}
      data-danger={danger || undefined}
      aria-label={label}
      title={label}
      disabled={pending}
      onClick={(event) => onClick(event.currentTarget)}
    >
      <Icon size={14} aria-hidden="true" />
    </button>
  );
  const edit = (opener: HTMLButtonElement) => {
    editOpener.current = opener;
    setEditing({ ...goal });
  };
  const objectiveText = cutObjective ? objective : title;
  const objectiveExpanded = cutObjective && detail;
  const objectiveClassName = objectiveExpanded ? undefined : 'session-rail-cut';
  const chevronIcon = detail ? (
    <ChevronDown size={12} className="session-rail-cv" aria-hidden="true" />
  ) : (
    <ChevronRight size={12} className="session-rail-cv" aria-hidden="true" />
  );
  const titleNode = showObjective ? (
    <button
      type="button"
      className="session-rail-row session-rail-goal-title"
      aria-expanded={detail}
      data-whole={objectiveExpanded || undefined}
      onClick={() => setDetail(!detail)}
    >
      <CapabilityIcon name="goal" size={14} className="session-rail-ic" />
      <span className={objectiveClassName}>{objectiveText}</span>
      {chevronIcon}
    </button>
  ) : (
    <p className="session-rail-goal-text session-rail-goal-marked">
      <CapabilityIcon name="goal" size={14} className="session-rail-ic" />
      <span>{title}</span>
    </p>
  );
  let goalControls: ReactNode = null;
  if (terminal) {
    goalControls = (
      <button
        type="button"
        className="session-rail-text-button"
        disabled={pending}
        onClick={() => void model.control('dismiss')}
      >
        {t('Dismiss goal')}
      </button>
    );
  } else if (!confirming) {
    const toggleControl = active
      ? iconButton(t('Pause'), Pause, () => void model.control('pause'))
      : iconButton(t('Resume'), Play, (button) => {
          if (exhausted) edit(button);
          else void model.control('resume');
        });
    goalControls = (
      <>
        {toggleControl}
        {iconButton(t('Edit goal'), Pencil, edit)}
        {iconButton(t('Stop goal'), Square, () => setConfirmStop(true), {
          danger: true,
          ref: (button) => {
            stopButton.current = button;
          },
        })}
        {/* A stalled Goal (paused, blocked, out of time) waits for the user: it can be let go, as on the island. */}
        {model.dismissible && (
          <>
            <span className="session-rail-goal-divider" aria-hidden="true" />
            {iconButton(t('Dismiss goal'), X, () => void model.control('dismiss'))}
          </>
        )}
      </>
    );
  }
  let noteNode: ReactNode = null;
  if (error) {
    noteNode = <ErrorNotice error={error} className="session-rail-note" />;
  } else if (goal.blocker) {
    noteNode = (
      <p className="session-rail-note" data-tone={model.noteTone === 'blocked' ? 'warning' : undefined}>
        {String(goal.blocker)}
      </p>
    );
  }
  return (
    <RailSection
      category="goal"
      title={t('Goal')}
      open={open}
      onToggle={onToggle}
      summary={<GoalState model={model} />}
      action={
        open &&
        goalControls && (
          <div className="session-rail-goal-actions" ref={actions}>
            {goalControls}
          </div>
        )
      }
    >
      <div ref={root} className="session-rail-goal">
        {titleNode}
        {showObjective && !cutObjective && detail && (
          <p className="session-rail-goal-text session-rail-muted">{objective}</p>
        )}
        <div className="session-rail-goal-line" role="status">
          <GoalState model={model} />
        </div>
        {confirming && (
          // biome-ignore lint/a11y/useSemanticElements: a fieldset's border and padding would change the panel.
          <div className="session-rail-goal-confirm" role="group" aria-label={t('Stop goal')}>
            <p>{t('Stop this goal? Progress is kept, but it will not resume automatically.')}</p>
            <button
              ref={cancelStop}
              type="button"
              className="session-rail-text-button"
              disabled={pending}
              onClick={() => setConfirmStop(false)}
            >
              {t('Cancel')}
            </button>
            <button
              type="button"
              className="session-rail-text-button"
              data-danger="true"
              disabled={pending}
              onClick={async () => {
                if (await model.control('stop')) setConfirmStop(false);
              }}
            >
              {t('Confirm stop')}
            </button>
          </div>
        )}
        {noteNode}
      </div>
      {editingShown && (
        <ComposerGoalDialog
          anchor={root}
          disabled={pending}
          initialGoal={editingShown}
          onSave={(value) =>
            model.control('edit', { objective: value.objective, time_limit_minutes: value.timeLimitMinutes })
          }
          onClose={() => setEditing(null)}
          returnFocus={() => {
            const opener = editOpener.current;
            (opener?.isConnected ? opener : actions.current?.querySelector<HTMLButtonElement>('button'))?.focus();
          }}
        />
      )}
    </RailSection>
  );
}

/** Assign each task a stable identity within the unfiltered plan so moving
 *  earlier tasks between Remaining and Done never rekeys surviving rows. */
function todoTaskKeys(todo: NonNullable<GoalModel['todo']>): Map<TodoItem['task'], string> {
  const keys = new Map<TodoItem['task'], string>();
  todo.phases.forEach((phase, phaseIndex) => {
    const seen = new Map<string, number>();
    for (const task of phase.tasks) {
      const content = String(task.content || '');
      const occurrence = seen.get(content) ?? 0;
      seen.set(content, occurrence + 1);
      keys.set(task, `${phaseIndex}:${content}:${occurrence}`);
    }
  });
  return keys;
}

/** Steps in plan order; with `headings`, each phase's first step follows its name. */
function TodoRows({
  items,
  phases,
  headings,
  taskKeys,
}: {
  items: TodoItem[];
  phases: NonNullable<GoalModel['todo']>['phases'];
  headings: boolean;
  taskKeys: ReadonlyMap<TodoItem['task'], string>;
}) {
  return items.map(({ task, phase }, index) => {
    const status = task.status || 'pending';
    const key = taskKeys.get(task) ?? `${phase}:${String(task.content || '')}`;
    return (
      <Fragment key={key}>
        {headings && (index === 0 || items[index - 1].phase !== phase) && (
          <p className="session-rail-phase">{phaseName(phases[phase]?.name)}</p>
        )}
        <div className="session-rail-row" data-status={status} title={String(task.note || task.content || '')}>
          <TodoGlyph status={status} />
          <span className="session-rail-cut">{String(task.content || '')}</span>
        </div>
      </Fragment>
    );
  });
}

/** The To-do category, as the island lists a plan: the remaining steps (the
 *  first few and every working one, the rest folded), then the done ones
 *  folded until the user expands them. */
export function TodoSection({
  model,
  open,
  onToggle,
  folds,
}: {
  model: Pick<GoalModel, 'todo' | 'progress'>;
  open: boolean;
  onToggle(): void;
  folds: Folds;
}) {
  const { todo, progress } = model;
  if (!todo) return null;
  const kind = todoStateKind(progress);
  const taskKeys = todoTaskKeys(todo);
  const { remaining, done, headings } = todoTaskGroups(todo);
  const { shown, rest } = todoRemainingSplit(remaining);
  const groups = [
    { key: 'rest', name: t('Rest {{n}}', { n: rest.length }), items: rest, open: folds.groupOpen('rest', false) },
    { key: 'done', name: todoDoneLabel(done), items: done, open: folds.groupOpen('done', false) },
  ].filter((group) => group.items.length > 0);
  const restFold = groups.find((group) => group.key === 'rest');
  const doneFold = groups.find((group) => group.key === 'done');
  const fold = (group: (typeof groups)[number]) => (
    <>
      <RailFold
        id={group.key}
        name={group.name}
        open={group.open}
        onToggle={() => folds.setGroups({ [group.key]: !group.open })}
      />
      {group.open && <TodoRows items={group.items} phases={todo.phases} headings={headings} taskKeys={taskKeys} />}
    </>
  );
  return (
    <RailSection
      category="todo"
      title={t('To-do')}
      count={
        <span className="session-rail-todo-figure" data-state={kind}>
          <GoalRing kind={kind} progress={progress} />
          {`${progress.completed}/${progress.total}`}
        </span>
      }
      open={open}
      onToggle={onToggle}
    >
      {remaining.length > 0 && (
        <div className="session-rail-group" data-group="remaining">
          <p className="session-rail-gl">{t('Remaining {{n}}', { n: remaining.length })}</p>
          <TodoRows items={shown} phases={todo.phases} headings={headings} taskKeys={taskKeys} />
          {restFold && fold(restFold)}
        </div>
      )}
      {doneFold && (
        <div className="session-rail-group" data-group="done">
          {fold(doneFold)}
        </div>
      )}
    </RailSection>
  );
}
