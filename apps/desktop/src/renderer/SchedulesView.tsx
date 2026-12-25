import { AlertCircle, Plus, Search } from 'lucide-react';
import { useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';

import type { DesktopApi, DesktopProjectSummary } from '../shared/contract';
import { SCHEDULE_CRON_INVALID, scheduleErrorCode } from '../shared/schedule-error-codes';
import type { RecordValue } from './desktop-types';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { ErrorNotice, type ScreenNotice } from './ErrorNotice';
import {
  AutomationAgentPicker,
  ExecutorAgentPicker,
  RoutineNeedsBot,
  RoutineSortChips,
  RoutineSideGroups,
  automationAgentOf,
  automationRunFields,
  executorAgentOf,
  executorRunFields,
  routinePausedText,
  useAutomationAgents,
  useExecutorAgents,
} from './automation-agent-picker';
import { ChangedElsewhere } from './changed-elsewhere';
import { localizeCodedError } from './localized-error';
import { showDesktopToast, showErrorToast } from './notifications';
import { OpenSelect } from './OpenSelect';
import { record, rows } from './record-utils';
import { RoutineItem, relativeTime } from './routine-list-item';
import {
  type Cadence,
  SCHEDULE_SORTS,
  type ScheduleSort,
  frequencyFromCron,
  routinePaused,
  scheduleCadence,
  scheduleGroups,
  useSortChoice,
} from './routine-sideview-model';
import { routineRows } from './routines-model';
import { describeSchedule, weekdayLabel, weekdayOptions } from './schedule-words';
import { useNewScheduleRequest } from './routine-editor-request';
import { RoomMemberFace } from './agent-room-parts';
import './routines.css';
import {
  AutomationAttachButton,
  AutomationAttachmentChips,
  AutomationMediaRefusal,
  attachmentsFromRecords,
  type AutomationAttachment,
} from './automation-attachments';
import { automationEditorCwd, automationProjectOptions, useTaskWorkspace } from './automation-editor-support';
import { SidebarPanelAction } from './session-sidebar-sections';
import { EditorDialogFooter, SidebarDialogLayer } from './sidebar-dialog';
import { DialogCloseGlyphs } from './ui/primitives';
import { useSidebarPanelDismiss } from './sidebar-panel-surface';
import {
  AUTOMATION_FILES_BY_REFERENCE,
  captureSidebarReferencePublication,
  readSidebarReference,
  updateSidebarReference,
  useSidebarReferences,
} from './sidebar-reference-cache';
import { useSidebarCapabilityRunner } from './use-sidebar-capability-runner';
import { CompactSwitch } from './settings/capability-controls';
import { emptyStateHost } from './empty-state-host';

type SchedulesApi = Partial<Pick<DesktopApi, 'invokeCapability' | 'getSnapshot' | 'listProjects' | 'getTaskWorkspace'>>;

const frequencyOptions = (): Array<{ value: Cadence; label: string }> => [
  { value: 'hourly', label: t('Hourly') },
  { value: 'interval', label: t('Interval') },
  { value: 'daily', label: t('Daily') },
  { value: 'weekdays', label: t('Weekdays') },
  { value: 'weekly', label: t('Weekly') },
  { value: 'once', label: t('One-shot') },
  { value: 'custom', label: t('Custom') },
];

// Announce that background sessions may have changed (App refreshes Recent).
// window.Event keeps the constructor tied to the ACTIVE window realm, so the
// jsdom test harness accepts it too; failures stay best-effort.
function notifySessionsRefresh(): void {
  try {
    window.dispatchEvent(new window.Event('mixdog:sessions-refresh'));
  } catch {
    // Sidebar refresh is a convenience; the 15s poll remains authoritative.
  }
}

interface ScheduleDraft {
  name: string;
  /** When it was made; a rename keeps it, so it tells the same schedule under another name. '' from an older core. */
  createdAt: string;
  description: string;
  frequency: Cadence;
  minute: string;
  clock: string;
  weekday: string;
  /** The saved cron as stored ('' for none): the Custom field starts from it. */
  cron: string;
  at: string;
  /** A fixed interval as its two fields show it. */
  every: { hours: string; minutes: string };
  /** The interval's first run in its field, '' for none, and the saved instant, whole. */
  first: string;
  firstAt: string;
  /** The saved one-shot instant, whole (the `at` field shows it to the minute). */
  whenAt: string;
  cwd: string;
  attachments: AutomationAttachment[];
  /** The bot it belongs to: each run is a turn in that bot's chat. */
  agent: string;
  /** The sub-agent that does the work first, the bot relaying its result; '' for none. */
  executor: string;
  instructions: string;
  enabled: boolean;
}

function datetimeLocalValue(date: Date): string {
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

const nextFullHour = (): string =>
  datetimeLocalValue(new Date(new Date().setHours(new Date().getHours() + 1, 0, 0, 0)));

/** The interval the two fields hold, in minutes; 0 when they hold none. */
function intervalMinutes({ hours, minutes }: ScheduleDraft['every']): number {
  const [h, m] = [Number(hours), Number(minutes)];
  return Number.isInteger(h) && Number.isInteger(m) && h >= 0 && m >= 0 ? h * 60 + m : 0;
}

// The cron expression for a repeating frequency, read from the editor's
// minute/clock fields — the inverse of frequencyFromCron.
function scheduleCron(frequency: Cadence, field: (name: string) => string, weekday: string): string {
  if (frequency === 'hourly') {
    const minute = Math.min(59, Math.max(0, Number(field('schedule-minute') || '0') || 0));
    return `${minute} * * * *`;
  }
  const [hour = '9', minute = '0'] = field('schedule-clock').split(':');
  const base = `${Number(minute)} ${Number(hour)}`;
  if (frequency === 'weekdays') return `${base} * * 1-5`;
  if (frequency === 'weekly') return `${base} * * ${weekday}`;
  return `${base} * * *`;
}

const scheduleSortOptions = (): Array<{ value: ScheduleSort; label: string }> => [
  { value: 'next', label: t('Next run') },
  { value: 'cadence', label: t('Cadence') },
  { value: 'bot', label: t('By bot') },
];

/** A cadence group's title. */
function cadenceLabel(cadence: Cadence): string {
  if (cadence === 'custom') return t('Other');
  return frequencyOptions().find((option) => option.value === cadence)?.label ?? cadence;
}

/** When in its cadence a schedule runs (its group names the cadence). */
function cadenceTime(schedule: RecordValue): string {
  const cadence = scheduleCadence(schedule);
  if (cadence === 'once' || cadence === 'interval' || cadence === 'custom') return describeSchedule(schedule);
  const parsed = frequencyFromCron(String(schedule.whenCron || ''));
  if (cadence === 'hourly') return `:${parsed.minute.padStart(2, '0')}`;
  if (cadence === 'weekly') {
    const day = weekdayLabel(parsed.weekday) ?? '';
    return `${day} ${parsed.clock}`;
  }
  return parsed.clock;
}

// Map the engine's schedule display shape (channel-admin scheduleToDisplay)
// onto editable form state. Results always deliver to the app session.
function scheduleDraft(schedule: RecordValue | undefined, defaultAgent: string): ScheduleDraft {
  const source = record(schedule);
  const whenAt = source.whenAt ? new Date(String(source.whenAt)) : null;
  const parsedAt = whenAt && !Number.isNaN(whenAt.getTime()) ? whenAt : null;
  const every = Number(source.everyMinutes) || 0;
  const firstAt = every ? new Date(String(source.firstAt)) : null;
  const cron = String(source.whenCron || '');
  const parsed = frequencyFromCron(cron);
  let frequency: Cadence = parsed.matched ? parsed.kind : 'custom';
  if (!cron) frequency = source.whenAt ? 'once' : 'daily';
  if (every) frequency = 'interval';
  return {
    name: String(source.name || ''),
    createdAt: String(source.createdAt || ''),
    description: String(source.description || ''),
    frequency,
    minute: parsed.minute,
    clock: parsed.clock,
    weekday: parsed.weekday,
    cron,
    at: parsedAt ? datetimeLocalValue(parsedAt) : '',
    whenAt: parsedAt ? parsedAt.toISOString() : '',
    every: every
      ? { hours: String(Math.floor(every / 60)), minutes: String(every % 60) }
      : { hours: '5', minutes: '0' },
    first: firstAt ? datetimeLocalValue(firstAt) : '',
    firstAt: firstAt ? firstAt.toISOString() : '',
    cwd: String(source.cwd || ''),
    attachments: attachmentsFromRecords(source.attachments),
    agent: automationAgentOf(schedule, defaultAgent),
    executor: executorAgentOf(schedule),
    instructions: String(source.instructions || ''),
    enabled: source.enabled !== false,
  };
}

/** The `saveSchedule` entry for the editor form's fields and its controlled state. */
function scheduleEntryFromForm(
  data: FormData,
  state: Pick<ScheduleDraft, 'agent' | 'executor' | 'attachments' | 'enabled' | 'cron' | 'every'> & {
    draft: ScheduleDraft;
    editing: boolean;
    frequency: Cadence;
    weekday: ScheduleDraft['weekday'];
    cwd: string;
  }
): RecordValue {
  const { draft, editing, frequency, weekday, cron, every, agent, executor, cwd, attachments, enabled } = state;
  const text = (name: string) => String(data.get(name) || '').trim();
  // An untouched run time keeps the saved instant to the millisecond,
  // so the save does not read as a new time (which re-arms a
  // finished one-shot).
  const at = text('schedule-at');
  const first = text('schedule-first');
  let timing: RecordValue;
  if (frequency === 'once') timing = { at: draft.whenAt && at === draft.at ? draft.whenAt : at };
  else if (frequency === 'interval') {
    timing = {
      everyMinutes: intervalMinutes(every),
      firstAt: draft.firstAt && first === draft.first ? draft.firstAt : new Date(first).toISOString(),
    };
  } else timing = { time: frequency === 'custom' ? cron.trim() : scheduleCron(frequency, text, weekday) };
  return {
    name: editing ? draft.name : text('schedule-name'),
    ...(editing && text('schedule-name') !== draft.name ? { newName: text('schedule-name') } : {}),
    description: draft.description,
    ...timing,
    ...automationRunFields(agent),
    ...executorRunFields(executor),
    ...(cwd ? { cwd } : {}),
    ...(attachments.length ? { attachments } : {}),
    instructions: text('schedule-instructions'),
    enabled,
    ...(editing ? { overwrite: true, ...(draft.createdAt ? { createdAt: draft.createdAt } : {}) } : {}),
  };
}
function ScheduleEditor({
  api,
  draft,
  editing,
  busy,
  running = false,
  projects,
  taskWorkspace,
  error = '',
  notice,
  onCancel,
  onSave,
  onToggle,
  onRun,
  onDelete,
}: {
  api: SchedulesApi | undefined;
  draft: ScheduleDraft;
  /** False for a new schedule, and once the opened one is gone: its save makes it again. */
  editing: boolean;
  busy: boolean;
  running?: boolean;
  projects: DesktopProjectSummary[];
  taskWorkspace: string;
  error?: ScreenNotice;
  notice?: ReactNode;
  onCancel(): void;
  onSave(entry: RecordValue): void;
  /** Resolves whether the stored routine took the new value. */
  onToggle?(enabled: boolean): Promise<boolean>;
  onRun?(): void;
  onDelete?(): void;
}) {
  const [frequency, setFrequency] = useState<Cadence>(draft.frequency);
  const [weekday, setWeekday] = useState(draft.weekday);
  const [cron, setCron] = useState(draft.cron);
  const [every, setEvery] = useState(draft.every);
  const [first] = useState(() => draft.first || nextFullHour());
  const cronErrorId = useId();
  const [agent, setAgent] = useState(draft.agent);
  const [executor, setExecutor] = useState(draft.executor);
  const [cwdEdit, setCwdEdit] = useState<string | null>(null);
  const { cwd, shown: shownCwd } = automationEditorCwd(draft.cwd, cwdEdit, taskWorkspace);
  const [attachments, setAttachments] = useState<AutomationAttachment[]>(draft.attachments);
  const [enabled, setEnabled] = useState(draft.enabled);
  const [formError, setFormError] = useState('');
  // Another client's new name shows unless another one was typed here.
  const nameField = useRef<HTMLInputElement>(null);
  const followedName = useRef(draft.name);
  useLayoutEffect(() => {
    const field = nameField.current;
    if (field?.value === followedName.current) field.value = draft.name;
    followedName.current = draft.name;
  }, [draft.name]);
  const projectOptions = automationProjectOptions(projects, shownCwd);
  // A refused expression is told at its field, and only until the user changes what was refused.
  const cronRefused = typeof error === 'object' && scheduleErrorCode(error.error) === SCHEDULE_CRON_INVALID;
  const [answeredError, setAnsweredError] = useState<ScreenNotice>('');
  const cronError =
    cronRefused && typeof error === 'object' && error !== answeredError && frequency === 'custom'
      ? error.summary || localizeCodedError(error.error)
      : '';
  return (
    <SidebarDialogLayer onClose={onCancel}>
      <section
        className="schedules-dialog schedules-editor-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="schedules-dialog-title"
      >
        <header>
          <h2 id="schedules-dialog-title">{editing ? t('Edit scheduled task') : t('Create scheduled task')}</h2>
          <div className="schedules-dialog-header-actions">
            <CompactSwitch
              label={t('Enabled')}
              checked={enabled}
              disabled={busy}
              onChange={(next) => {
                setEnabled(next);
                if (!editing || !onToggle) return;
                // A refused toggle left the stored value, so Save must not write the flipped one.
                void onToggle(next).then((applied) => {
                  if (!applied) setEnabled(!next);
                });
              }}
            />
            <button type="button" aria-label={t('Close schedule editor')} onClick={onCancel}>
              <DialogCloseGlyphs />
            </button>
          </div>
        </header>
        <form
          onSubmit={(event: FormEvent<HTMLFormElement>) => {
            event.preventDefault();
            setFormError('');
            onSave(
              scheduleEntryFromForm(new FormData(event.currentTarget), {
                draft,
                editing,
                frequency,
                weekday,
                cron,
                every,
                agent,
                executor,
                cwd,
                attachments,
                enabled,
              })
            );
          }}
        >
          <label className="schedules-field">
            <span>{t('Name')}</span>
            <input
              ref={nameField}
              name="schedule-name"
              defaultValue={draft.name}
              placeholder="daily-briefing"
              required
              // biome-ignore lint/a11y/noAutofocus: the schedule name field is the first input of a freshly opened editor form
              autoFocus
              disabled={busy}
              maxLength={64}
            />
          </label>
          {/* Field order: composer right under Name, then
            Project → Delivery → Frequency as labeled fields. */}
          <div className="schedules-composer">
            <textarea
              name="schedule-instructions"
              defaultValue={draft.instructions}
              required
              disabled={busy}
              placeholder={t('What should happen when this schedule fires?')}
              aria-label={t('Schedule instructions')}
            />
            <AutomationAttachmentChips attachments={attachments} disabled={busy} onChange={setAttachments} />
            <div className="composer-footer schedules-composer-footer">
              <AutomationAttachButton
                attachments={attachments}
                disabled={busy}
                ariaLabel={t('Attach files to this schedule')}
                onChange={setAttachments}
                onError={setFormError}
              />
              <AutomationAgentPicker
                api={api}
                value={agent}
                disabled={busy}
                ariaLabel={t('Schedule bot')}
                onChange={(next) => {
                  setAgent(next);
                  setFormError('');
                }}
              />
            </div>
          </div>
          <AutomationMediaRefusal api={api} attachments={attachments} agent={agent} executor={executor} />
          <div className="schedules-field">
            <span>{t('Project')}</span>
            <div className="schedules-frequency">
              <OpenSelect
                ariaLabel={t('Schedule project')}
                value={shownCwd || '__none__'}
                disabled={busy}
                options={projectOptions}
                onChange={(next) => setCwdEdit(next === '__none__' ? '' : next)}
              />
            </div>
          </div>
          <div className="schedules-field">
            <span>{t('Executor')}</span>
            <div className="schedules-frequency">
              <ExecutorAgentPicker
                api={api}
                value={executor}
                disabled={busy}
                ariaLabel={t('Schedule executor')}
                onChange={(next) => {
                  setExecutor(next);
                  setFormError('');
                }}
              />
            </div>
          </div>
          <div className="schedules-field">
            <span>{t('Frequency')}</span>
            <div className="schedules-frequency">
              <OpenSelect
                ariaLabel={t('Schedule frequency')}
                value={frequency}
                disabled={busy}
                options={frequencyOptions()}
                onChange={(value) => {
                  setAnsweredError(error);
                  setFrequency(
                    (frequencyOptions().some((option) => option.value === value) ? value : 'daily') as Cadence
                  );
                }}
              />
              {frequency === 'custom' && (
                <input
                  name="schedule-cron"
                  className="schedules-cron"
                  value={cron}
                  onChange={(event) => {
                    setAnsweredError(error);
                    setCron(event.currentTarget.value);
                  }}
                  disabled={busy}
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="*/15 9-18 * * 1-5"
                  aria-label={t('Cron expression')}
                  aria-invalid={cronError ? true : undefined}
                  aria-describedby={cronError ? cronErrorId : undefined}
                />
              )}
              {frequency === 'hourly' && (
                <input
                  name="schedule-minute"
                  type="number"
                  min={0}
                  max={59}
                  defaultValue={draft.minute}
                  required
                  disabled={busy}
                  aria-label={t('Minute of each hour')}
                />
              )}
              {frequency === 'interval' && (
                <>
                  <input
                    type="number"
                    className="schedules-every"
                    min={0}
                    value={every.hours}
                    onChange={(event) => setEvery({ ...every, hours: event.currentTarget.value })}
                    required
                    disabled={busy}
                    aria-label={t('Hours')}
                  />
                  <span aria-hidden="true">{t('Interval: hours')}</span>
                  <input
                    type="number"
                    className="schedules-every"
                    min={0}
                    max={59}
                    value={every.minutes}
                    onChange={(event) => setEvery({ ...every, minutes: event.currentTarget.value })}
                    required
                    disabled={busy}
                    aria-label={t('Minutes')}
                  />
                  <span aria-hidden="true">{t('Interval: minutes')}</span>
                </>
              )}
              {(frequency === 'daily' || frequency === 'weekdays') && (
                <input
                  name="schedule-clock"
                  type="time"
                  defaultValue={draft.clock}
                  required
                  disabled={busy}
                  aria-label={t('Time of day')}
                />
              )}
              {frequency === 'weekly' && (
                <>
                  <OpenSelect
                    ariaLabel={t('Weekday')}
                    value={weekday}
                    disabled={busy}
                    options={weekdayOptions()}
                    onChange={setWeekday}
                  />
                  <input
                    name="schedule-clock"
                    type="time"
                    defaultValue={draft.clock}
                    required
                    disabled={busy}
                    aria-label={t('Time of day')}
                  />
                </>
              )}
              {frequency === 'once' && (
                <input
                  name="schedule-at"
                  type="datetime-local"
                  defaultValue={draft.at}
                  required
                  disabled={busy}
                  aria-label={t('Run at')}
                />
              )}
            </div>
            {frequency === 'interval' && (
              <div className="schedules-frequency">
                <span className="schedules-first" aria-hidden="true">
                  {t('First run')}
                </span>
                <input
                  name="schedule-first"
                  type="datetime-local"
                  defaultValue={first}
                  required
                  disabled={busy}
                  aria-label={t('First run')}
                />
              </div>
            )}
            {cronError && (
              <p id={cronErrorId} className="schedules-field-error" role="alert">
                <AlertCircle size={14} aria-hidden="true" />
                <span>{cronError}</span>
              </p>
            )}
          </div>
          <EditorDialogFooter
            error={formError || (cronRefused ? '' : error)}
            notice={notice}
            busy={busy}
            saveDisabled={
              (frequency === 'custom' && !cron.trim()) || (frequency === 'interval' && intervalMinutes(every) < 1)
            }
            onCancel={onCancel}
            onDelete={editing ? onDelete : undefined}
          >
            {editing && onRun && (
              <button type="button" disabled={busy || running} onClick={onRun}>
                {running ? t('Running…') : t('Run now')}
              </button>
            )}
          </EditorDialogFooter>
        </form>
      </section>
    </SidebarDialogLayer>
  );
}

// Projects can arrive on a later push. They don't gate the schedule list or saves.
const SCHEDULE_REFERENCE_KEYS = ['channelSetup'] as const;
const PROJECT_REFERENCE_KEYS = ['projects'] as const;

// Scheduled-tasks panel (rail -> Schedules): a compact searchable list in the
// session-panel area, plus a popup editor.
export function SchedulesPane({
  api = window.mixdogDesktop,
  active = true,
  runningNames,
}: {
  api?: SchedulesApi;
  active?: boolean;
  runningNames?: ReadonlySet<string>;
}) {
  // Seeded synchronously from the shared cache: a warm boot paints rows on the
  // first render instead of showing a loading cover, and re-entry revalidates
  // silently underneath the rows that are already there.
  const {
    values,
    loading,
    error: refreshError,
    completeMutation,
  } = useSidebarReferences(api, SCHEDULE_REFERENCE_KEYS, active);
  const setup = values.channelSetup;
  // Routines are bot-based: with no bot at all, none can be made.
  const bots = useAutomationAgents(api, active);
  const noBot = bots.ready && bots.members.length === 0;
  const defaultAgent = bots.members[0]?.id ?? '';
  const executors = useExecutorAgents(api, active);
  const {
    values: { projects },
  } = useSidebarReferences(api, PROJECT_REFERENCE_KEYS, active);
  const taskWorkspace = useTaskWorkspace(api, active);
  const [editor, setEditor] = useState<{ id: number; name: string; draft: ScheduleDraft; hadBot: boolean } | null>(
    null
  );
  // An editor opened while there was a bot keeps what was typed when another client deletes the last one.
  const editorBlocked = noBot && !editor?.hadBot;
  useEffect(() => {
    if (editor && !editor.hadBot && bots.ready && !noBot)
      setEditor((current) => (current === editor ? { ...editor, hadBot: true } : current));
  }, [bots.ready, noBot, editor]);
  const mounted = useRef<{ api: SchedulesApi | undefined; editorVisible: boolean } | null>(null);
  useLayoutEffect(() => {
    mounted.current = { api, editorVisible: active && !editorBlocked };
    return () => {
      mounted.current = null;
    };
  }, [api, active, editorBlocked]);
  const { pending, error, run } = useSidebarCapabilityRunner({
    api,
    completeMutation,
    toastScope: 'schedule',
    onSuccess: notifySessionsRefresh,
  });
  const [query, setQuery] = useState('');
  const nextEditorId = useRef(0);
  // A room request can replace the editor before React commits that render.
  const currentEditorId = useRef<number | null>(null);
  const [submittedEditorId, setSubmittedEditorId] = useState<number>();
  const openEditor = (name: string, draft: ScheduleDraft) => {
    const id = ++nextEditorId.current;
    currentEditorId.current = id;
    setEditor({ id, name, draft, hadBot: false });
  };
  const closeEditor = () => {
    currentEditorId.current = null;
    setEditor(null);
  };
  // A bot room's "Create routine": the new-schedule editor with that bot preselected.
  useNewScheduleRequest(active, (agentId) => {
    openEditor('', scheduleDraft(undefined, agentId));
  });
  const [runningName, setRunningName] = useState('');
  // The editor portals to document.body, so the sidebar's inert/aria-hidden
  // does not reach it: a collapsed sidebar — or another destination taking the
  // panel area — must close it explicitly. Search state is untouched.
  useSidebarPanelDismiss(active, closeEditor);
  const busy = Boolean(pending) || loading;

  const schedules = rows(setup.schedules);
  // The opened schedule as it is stored now, under whatever name another client gave it meanwhile.
  const openedAt = editor?.draft.createdAt;
  const sameSchedule = openedAt ? schedules.filter((row) => row.createdAt === openedAt) : [];
  const stored =
    sameSchedule.length === 1
      ? sameSchedule[0]
      : schedules.find((row) => Boolean(editor?.name) && row.name === editor?.name);
  const storedName = stored ? String(stored.name) : '';
  const gone = Boolean(editor?.name) && !stored;
  const storedDraft = editor && stored ? scheduleDraft(stored, editor.draft.agent) : undefined;
  const changedElsewhere =
    !busy && editor !== null && (gone || (storedDraft && JSON.stringify(storedDraft) !== JSON.stringify(editor.draft)));
  const [sort, setSort] = useSortChoice<ScheduleSort>('mixdog.sidebar-sort.schedules.v1', SCHEDULE_SORTS, 'next');
  const runNow = async (name: string) => {
    if (!api?.invokeCapability || runningName) return;
    setRunningName(name);
    try {
      await api.invokeCapability({ capability: 'runScheduleNow', args: [name] });
      showDesktopToast(t('"{{name}}" finished. Its result is in the bot\'s chat.', { name }), 'success');
      void completeMutation('runScheduleNow');
      notifySessionsRefresh();
    } catch (reason) {
      // A coded refusal is worded by its code; any other failure heads with the run that failed, raw behind details.
      // Its text is never classified: it quotes the schedule's name, which can read as any cause.
      const scope = `schedule:run:${name}`;
      showErrorToast(localizeCodedError(reason) || t('Couldn\'t run "{{name}}".', { name }), reason, { scope });
    } finally {
      setRunningName('');
    }
  };
  const text = query.trim().toLowerCase();
  const visible = schedules.filter((schedule) => {
    if (!text) return true;
    const executor = executorAgentOf(schedule);
    return [
      schedule.name,
      schedule.description,
      schedule.time,
      bots.label(automationAgentOf(schedule)).name,
      executor && executors.label(executor),
    ]
      .map((value) => String(value || '').toLowerCase())
      .join(' ')
      .includes(text);
  });
  const saveSchedule = async (entry: RecordValue) => {
    if (busy || !editor || currentEditorId.current !== editor.id) return;
    const catalogUnchanged = captureSidebarReferencePublication('channelSetup');
    const sameEditor = () => mounted.current?.api === api && currentEditorId.current === editor.id;
    setSubmittedEditorId(editor.id);
    const result = await run('saveSchedule', [entry, AUTOMATION_FILES_BY_REFERENCE], {
      showErrorInline: () => sameEditor() && mounted.current?.editorVisible === true,
      onSaved(value) {
        // An intervening publication may have observed a create and a delete
        // even if the catalog is now identical to the one at submit time.
        if (mounted.current?.api !== api || !catalogUnchanged()) return;
        const saved = record(value);
        if (typeof saved.name !== 'string' || !saved.name) return;
        const latest = readSidebarReference('channelSetup');
        const schedules = rows(latest.schedules);
        updateSidebarReference('channelSetup', {
          ...latest,
          schedules: [...schedules.filter((row) => row.name !== saved.name && row.name !== entry.name), saved],
        });
      },
    });
    if (result !== undefined && sameEditor()) closeEditor();
  };

  return (
    <div
      className="schedules-pane stable-surface-preserved stable-takeover-surface"
      data-surface-active={active ? 'true' : 'false'}
      inert={active ? undefined : true}
      aria-hidden={active ? undefined : true}
    >
      <div className="schedules-page">
        {/* Title and primary action live in the sidebar panel header; with no
          bot there is nothing to add yet. */}
        {!noBot && (
          <SidebarPanelAction
            active={active}
            label={t('New schedule')}
            icon={Plus}
            className="schedules-add"
            disabled={busy}
            onClick={() => openEditor('', scheduleDraft(undefined, defaultAgent))}
          />
        )}
        <div className="schedules-search">
          <Search size={14} aria-hidden="true" />
          <input
            aria-label={t('Search schedules')}
            placeholder={t('Search schedules…')}
            value={query}
            onChange={(event) => setQuery(event.currentTarget.value)}
          />
        </div>
        {active && editor && editorBlocked && (
          <SidebarDialogLayer onClose={closeEditor}>
            <section className="schedules-dialog" role="dialog" aria-modal="true" aria-label={t('New schedule')}>
              <RoutineNeedsBot />
            </section>
          </SidebarDialogLayer>
        )}
        {active && editor && !editorBlocked && (
          <ScheduleEditor
            api={api}
            key={editor.id}
            draft={storedDraft ? { ...editor.draft, name: storedName, createdAt: storedDraft.createdAt } : editor.draft}
            editing={Boolean(stored)}
            busy={busy}
            running={Boolean(storedName) && runningName === storedName}
            projects={projects}
            taskWorkspace={taskWorkspace}
            error={editor.id === submittedEditorId ? error : ''}
            notice={
              changedElsewhere && (
                <ChangedElsewhere onReload={storedDraft && (() => openEditor(storedName, storedDraft))} />
              )
            }
            onCancel={closeEditor}
            onRun={storedName ? () => void runNow(storedName) : undefined}
            onDelete={
              storedName
                ? () => {
                    closeEditor();
                    void run('deleteSchedule', [storedName], 'toast');
                  }
                : undefined
            }
            onSave={(entry) => void saveSchedule(entry)}
            onToggle={async (enabled) => {
              if ((await run('setScheduleEnabled', [storedName, enabled], 'toast')) === undefined) return false;
              setEditor((current) =>
                current?.id === editor.id ? { ...current, draft: { ...current.draft, enabled } } : current
              );
              return true;
            }}
          />
        )}
        {/* Reserve the first-read list, without claiming it is empty. Cached
          rows stay visible while their background refresh runs. */}
        {loading && <InitialSurface />}
        {!loading && refreshError && (
          <ErrorNotice
            summary={t('Could not refresh the schedule list.')}
            error={refreshError}
            role="status"
            alone={!noBot && visible.length === 0}
          />
        )}
        {!loading && !noBot && schedules.length > 0 && (
          <RoutineSortChips value={sort} options={scheduleSortOptions()} onChange={setSort} />
        )}
        {!loading && noBot && <RoutineNeedsBot />}
        {!loading && visible.length > 0 && (
          <RoutineSideGroups
            groups={scheduleGroups(
              visible,
              sort,
              bots.members.map((member) => member.id)
            )}
            title={(group) => cadenceLabel(String(group.key).replace('cadence:', '') as Cadence)}
            bot={bots.label}
          >
            {(schedule) => {
              const name = String(schedule.name);
              const owner = automationAgentOf(schedule);
              const bot = bots.label(owner);
              // routineRows keeps the routine tab's state (last run, auto-pause).
              const row = routineRows([schedule], owner)[0];
              const paused = routinePausedText(schedule, row.pausedAfter);
              const executor = executorAgentOf(schedule);
              const runBy = executor ? executors.label(executor) : '';
              const when =
                sort === 'bot'
                  ? [describeSchedule(schedule), runBy, paused || (row.nextAt !== null ? relativeTime(row.nextAt) : '')]
                  : sort === 'cadence'
                    ? [bot.name, runBy, cadenceTime(schedule), paused]
                    : [
                        bot.name,
                        runBy,
                        paused || (row.nextAt !== null ? relativeTime(row.nextAt) : describeSchedule(schedule)),
                      ];
              return (
                <RoutineItem
                  key={name}
                  name={name}
                  enabled={row.enabled}
                  held={routinePaused(schedule)}
                  last={row.last}
                  detail={when.filter(Boolean).join(' · ')}
                  health={row}
                  leading={
                    sort === 'bot' ? undefined : <RoomMemberFace member={bot} className="automation-agent-face" />
                  }
                  running={runningNames?.has(name) === true || runningName === name}
                  busy={busy}
                  onOpen={() => openEditor(name, scheduleDraft(schedule, defaultAgent))}
                  onToggle={(enabled) => void run('setScheduleEnabled', [name, enabled], 'toast')}
                  onRun={() => void runNow(name)}
                  onRetryDelivery={() => void run('retryRoutineDelivery', ['schedule', name], 'toast')}
                  onDelete={() => void run('deleteSchedule', [name], 'toast')}
                />
              );
            }}
          </RoutineSideGroups>
        )}
        {!loading && !refreshError && !noBot && visible.length === 0 && (
          <div className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
            <p>{t('No schedules.')}</p>
          </div>
        )}
      </div>
    </div>
  );
}
