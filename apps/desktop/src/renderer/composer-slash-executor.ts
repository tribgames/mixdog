// Slash-command execution for the composer: one executor per render, bound
// to the pane's session/model props and the composer's notice/error sinks.
// Returns false when the command failed or was refused so the caller keeps
// the draft; true otherwise.
import type {
  DesktopCapability,
  DesktopCapabilityResult,
  DesktopModelSelection,
  DesktopPromptContent,
  DesktopStreamPosition,
  DesktopSubmitOptions,
  SessionSnapshot,
} from '../shared/contract';
import type { GoalSnapshot } from './desktop-types';
import { goalStatusLabel } from './session-goal-presentation';
import { effortAutoField, hostRouteAutoEffort } from './auto-effort-store';
import { defaultEffortLevel, type RouteSpeed, speedRouteFields } from './model-route-utils';
import {
  resolveDesktopSlashCommand,
  slashCommandNotApplicable,
  type CommandSurface as CommandSurfaceName,
  type SettingsSection,
} from './slash-commands';
import { confirmAction } from './app-confirm';
import { announceConnectorsChanged, openConnectorsTab, startConnectorLogin } from './connector-connect';
import { connectorAccountRows } from './connectors-model';
import { confirmText } from './confirm-text';
import { t } from './i18n';
import {
  isPersistentEffort,
  offersPersistent,
  PERSISTENT_EFFORT,
  persistentInEffect,
  type RouteEffortState,
} from './persistent-effort';
import { modelRouteDisplayParts } from './provider-display';
import { readHeldCapability } from './section-capabilities';
import {
  beginModelSelection,
  settleModelSelection,
  shownModelSelection,
  streamMarkAfterCall,
} from './use-model-selection';
import { TURN_LOCKED_SLASH_COMMANDS, asRecord } from './text-format';

type SlashExecutorDeps = {
  draftMode?: boolean;
  sessionId?: string;
  turnBusy: boolean;
  provider: string;
  model: string;
  /** The external agent the session runs on, by name, and the controls its model has no use for; absent on a
   *  provider's model. */
  agentRoute?: { label: string; notApplicable: ReadonlySet<string> } | null;
  effort: string;
  fast: boolean;
  fastCapable: boolean;
  /** Explicit per-route Auto reasoning choice (`true` = Auto, `false` = manual level). */
  effortAuto?: boolean;
  modelParameters?: Record<string, string>;
  /** Whether the current model offers the Ultrafast service tier. */
  ultrafastCapable?: () => boolean;
  /** The conversation's route effort as its picker shows it (`useRouteEffort`); null before it is first read. */
  routeEffort?: () => RouteEffortState | null;
  onDraftModelSelection?: (selection: DesktopModelSelection) => void;
  onRoutePreferenceApplied?: (selection: DesktopModelSelection, options?: { modelChoice?: boolean }) => void;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  invokeCapabilityResult: <T>(
    capability: DesktopCapability,
    args?: unknown[]
  ) => Promise<DesktopCapabilityResult<T> | undefined>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
  submit: (content: DesktopPromptContent, options?: DesktopSubmitOptions) => Promise<unknown>;
  setAttachmentError: (message: string) => void;
  clearNotice: () => void;
  showNotice: (message: string) => void;
  openGoalDialog: () => void;
  /** /btw opens the side-question card above the composer. */
  onBtw: (sessionId: string, question: string) => void;
  /** /skills opens the composer's add menu, where a skill is picked for the next message. */
  openSkillMenu: () => void;
  onNewTask: () => void;
  onClearToNewTask?: () => void;
  onResumeSession: (id: string) => void;
  onOpenSessions: () => void;
  onOpenProjects: () => void;
  onOpenSettings: (section?: SettingsSection | null) => void;
  onOpenCommandSurface: (surface: CommandSurfaceName) => void;
  /** /fork (alias /inherit) runs the carry in place, like the context card's button. */
  onInherit?: () => Promise<boolean>;
  /** A command the session holds for the running turn's end (/compact):
   *  it shows in the transcript until then. */
  onSlashHeld?: (text: string) => void;
};

type SlashRun = { deps: SlashExecutorDeps; failed: boolean };
type SlashCommand = NonNullable<ReturnType<typeof resolveDesktopSlashCommand>>;

const STATUS_ARGUMENTS = ['status', 'current', 'show'];
/** The runtime's answer to a new Goal while a stalled one exists. */
const GOAL_REPLACE_REQUIRED = 'goal-replace-required';

export function createSlashExecutor(deps: SlashExecutorDeps) {
  return async (raw: string): Promise<boolean> => {
    const [token, ...tail] = raw.trim().slice(1).split(/\s+/);
    const rawName = token.toLowerCase();
    const argument = tail.join(' ').trim();
    const command = resolveDesktopSlashCommand(rawName);
    if (!command) {
      deps.setAttachmentError(t('Unknown command: /{{name}}', { name: rawName }));
      return false;
    }
    deps.setAttachmentError('');
    deps.clearNotice();
    if (deps.agentRoute && slashCommandNotApplicable(command.name, deps.agentRoute.notApplicable)) {
      deps.showNotice(
        t('{{name}} runs its own model settings, so /{{command}} does not apply to this session.', {
          name: deps.agentRoute.label,
          command: command.name,
        })
      );
      return true;
    }
    if (deps.turnBusy && TURN_LOCKED_SLASH_COMMANDS.has(command.name)) {
      deps.setAttachmentError(t('Wait for the current turn to finish before /{{name}}.', { name: rawName }));
      return false;
    }
    const run: SlashRun = { deps, failed: false };
    const outcome = await runSlashCommand(run, command, rawName, argument);
    return outcome ?? !run.failed;
  };
}

// A resolved boolean ends the command; undefined falls through to the
// invocation-failure check.
async function runSlashCommand(
  run: SlashRun,
  command: SlashCommand,
  rawName: string,
  argument: string
): Promise<boolean | undefined> {
  const { deps } = run;
  const name = command.name;
  if (rawName === 'new' || name === 'clear') return runNewOrClear(run, rawName);
  if (name === 'btw') return runBtw(run, argument);
  if (name === 'goal') return runGoal(run, argument);
  if (name === 'fast') return runFast(run, argument);
  if (name === 'persistent') return runPersistent(run);
  if (name === 'stop') return runStopShells(run);
  if (name === 'shells') return runShells(run, argument);
  if (name === 'mcp' && /^(login|logout)(\s|$)/i.test(argument)) return runMcpAuth(run, argument);
  if (name === 'model' && argument) return runModel(run, argument);
  if (name === 'fork' && deps.onInherit) return runInherit(run, deps.onInherit);
  if (name === 'project') deps.onOpenProjects();
  else if (name === 'resume' && argument) deps.onResumeSession(argument);
  else if (name === 'resume') deps.onOpenSessions();
  else if (name === 'compact') await runCompact(run, rawName);
  else if (name === 'doctor') deps.onOpenCommandSurface('doctor');
  else if (name === 'settings') deps.onOpenSettings();
  // Desktop /quit leaves THIS task, not the app: it rides the same
  // close path as Ctrl+W, so unsaved-close guards and group collapse apply.
  // Explicit app quit stays in the File menu.
  else if (command.action === 'close-task') window.dispatchEvent(new CustomEvent('mixdog:close-active-tab'));
  else if (name === 'autoclear' && argument) await runAutoClear(run, argument);
  else if (name === 'outputstyle' && argument) await runOutputStyle(run, argument);
  else if (name === 'theme' && argument) await runTheme(run, argument);
  else if (name === 'effort' && argument) await runEffort(run, argument);
  else if (name === 'model') deps.onOpenSettings('model');
  else if (name === 'usage') await runUsage(run, argument);
  else if (name === 'skills') deps.openSkillMenu();
  else if (command.surface) deps.onOpenCommandSurface(command.surface);
  else if (command.settingsRow) deps.onOpenSettings(command.settingsRow);
  return undefined;
}

// /compact during a turn is scheduled by the session for the turn's end.
async function runCompact(run: SlashRun, rawName: string) {
  const busy = run.deps.turnBusy;
  await commandCapability(run, 'compact');
  if (busy && !run.failed) run.deps.onSlashHeld?.(`/${rawName}`);
}

const shellJobsOf = (listed: ReturnType<typeof asRecord>) =>
  (Array.isArray(listed?.jobs) ? listed.jobs : []).map(asRecord);

// /stop: every background shell of this session, after one confirmation. The
// stop itself is the same confirmed cancel as a shell row's Stop button.
async function runStopShells(run: SlashRun): Promise<undefined> {
  const listed = asRecord(await commandCapability<unknown>(run, 'listStoppableShellJobs'));
  if (run.failed) return undefined;
  const jobs = shellJobsOf(listed);
  if (!jobs.length) {
    run.deps.showNotice(t('No background shells are running.'));
    return undefined;
  }
  const commands = jobs
    .map((job) => `• ${confirmText(String(job?.label || job?.command || job?.taskId || ''))}`)
    .join('\n');
  const confirmed = await confirmAction(
    `${t('Stop background shells ({{total}})?', { total: jobs.length })}\n${commands}`,
    {
      danger: true,
      confirmLabel: t('Stop'),
    }
  );
  if (!confirmed) return undefined;
  const result = asRecord(await commandCapability<unknown>(run, 'stopShellJobs'));
  if (run.failed) return undefined;
  const stopped = Number(result?.stopped) || 0;
  const stopping = Number(result?.stopping) || 0;
  run.deps.showNotice(
    stopping
      ? t('Stopped background shells: {{stopped}} · still stopping: {{stopping}}', { stopped, stopping })
      : t('Stopped background shells: {{stopped}}', { stopped })
  );
  return undefined;
}

// /mcp login|logout <name>: the connector sign-in and sign-out of the 커넥터
// tab. Login opens that tab, where the flow (and any paste-back) is shown.
async function runMcpAuth(run: SlashRun, argument: string): Promise<undefined> {
  const { deps } = run;
  const [rawAction, ...rest] = argument.split(/\s+/);
  const action = rawAction.toLowerCase();
  const serverName = rest.join(' ');
  if (!serverName) {
    deps.setAttachmentError(t('Usage: {{usage}}', { usage: `/mcp ${action} <name>` }));
    run.failed = true;
    return undefined;
  }
  const status = asRecord(await commandCapability<unknown>(run, 'mcpStatus'));
  if (run.failed) return undefined;
  const listed = (Array.isArray(status?.servers) ? status.servers : []).flatMap((server) => {
    const row = asRecord(server);
    return row ? [row] : [];
  });
  if (!connectorAccountRows(listed).some((server) => server.name === serverName)) {
    deps.setAttachmentError(t('Unknown MCP server: {{name}}', { name: serverName }));
    run.failed = true;
    return undefined;
  }
  if (action === 'login') {
    openConnectorsTab();
    await startConnectorLogin(serverName, serverName);
    return undefined;
  }
  await commandCapability(run, 'signOutMcpServer', [serverName]);
  if (run.failed) return undefined;
  announceConnectorsChanged();
  deps.showNotice(t('MCP signed out of {{name}}', { name: serverName }));
  return undefined;
}

// /shells: this session's shells; `release <task_id>` force-releases one whose
// termination is unconfirmed, after the same confirmation a shell row asks.
async function runShells(run: SlashRun, argument: string): Promise<undefined> {
  const { deps } = run;
  const [action, taskId] = argument.split(/\s+/).filter(Boolean);
  if (action) {
    if (action !== 'release' || !taskId) {
      deps.setAttachmentError(t('Usage: {{usage}}', { usage: '/shells [release <task_id> [--confirm]]' }));
      run.failed = true;
      return undefined;
    }
    const confirmed = await confirmAction(
      t('Releasing {{id}} unlocks its folder although its processes may still be running. Release it?', {
        id: confirmText(taskId),
      }),
      { danger: true, confirmLabel: t('Release') }
    );
    if (!confirmed) return undefined;
    const result = asRecord(await commandCapability<unknown>(run, 'releaseShellJob', [taskId]));
    if (run.failed) return undefined;
    deps.showNotice(
      result?.released === true
        ? t('Released {{id}}.', { id: taskId })
        : t('Couldn’t release {{id}}: {{error}}', { id: taskId, error: String(result?.error || 'unavailable') })
    );
    return undefined;
  }
  const listed = asRecord(await commandCapability<unknown>(run, 'listShellJobs'));
  if (run.failed) return undefined;
  const jobs = shellJobsOf(listed);
  if (!jobs.length) {
    deps.showNotice(t('No shells are running.'));
    return undefined;
  }
  const lines = jobs.map(
    (job) =>
      `${job?.taskId}  ${job?.terminationUnconfirmed ? t('termination unconfirmed') : t('running')}  ${job?.label || job?.command}`
  );
  if (jobs.some((job) => job?.terminationUnconfirmed))
    lines.push(t('Release a held shell with /shells release <task_id>.'));
  deps.showNotice(lines.join('\n'));
  return undefined;
}

// A draft pane only answers the read-only commands and the effort change
// (which becomes the draft's model selection); everything else needs a
// started task.
async function commandCapability<T>(run: SlashRun, capability: DesktopCapability, args: unknown[] = []) {
  const { deps } = run;
  if (deps.draftMode && capability === 'setEffort' && deps.onDraftModelSelection && deps.provider && deps.model) {
    const nextEffort = String(args[0] || deps.effort);
    const isAuto = nextEffort.trim().toLowerCase() === 'auto';
    // An explicit level turns the route's Auto effort off; `"auto"` turns it on.
    deps.onDraftModelSelection(
      modelSelection(deps, {
        ...(isAuto ? {} : { effort: nextEffort }),
        ...(deps.fastCapable ? { fast: deps.fast } : {}),
        ...(hostRouteAutoEffort() ? { effortAuto: isAuto } : {}),
      })
    );
    return (isAuto ? 'auto' : nextEffort) as T;
  }
  if (deps.draftMode && capability !== 'listPresets' && capability !== 'getUsageDashboard') {
    deps.setAttachmentError(t('Start the task with a message before running this command.'));
    run.failed = true;
    return undefined;
  }
  const result = await deps.invokeCapabilityResult<T>(capability, args);
  if (result === undefined) {
    run.failed = true;
    return undefined;
  }
  return result.value;
}

function modelSelection(
  deps: SlashExecutorDeps,
  patch: { effort?: string; fast?: boolean; effortAuto?: boolean; modelParameters?: Record<string, string> }
): DesktopModelSelection {
  const { provider, model, effort } = deps;
  const { modelParameters = deps.modelParameters, ...rest } = patch;
  return {
    provider,
    model,
    effort,
    ...effortAutoField(deps.effortAuto, true),
    ...rest,
    ...(modelParameters && Object.keys(modelParameters).length ? { modelParameters } : {}),
  };
}

// A session pane's /new and /clear close THIS session tab and open a New Task
// in its place (settings inherited). Outside a session pane /new opens a
// draft and /clear clears the engine.
async function runNewOrClear(run: SlashRun, rawName: string): Promise<undefined> {
  const { deps } = run;
  if (!deps.draftMode && deps.sessionId && deps.onClearToNewTask) deps.onClearToNewTask();
  else if (rawName === 'new') deps.onNewTask();
  else await commandCapability(run, 'clear');
  return undefined;
}

// A side question never queues or interrupts the turn: the card owns it, so
// this works while the main agent runs. An empty question keeps the draft.
function runBtw(run: SlashRun, argument: string): boolean {
  const { deps } = run;
  if (!argument) {
    deps.setAttachmentError(t('Usage: {{usage}}', { usage: '/btw <question>' }));
    return false;
  }
  if (deps.draftMode || !deps.sessionId) {
    deps.setAttachmentError(t('Start the task with a message before running this command.'));
    return false;
  }
  deps.onBtw(deps.sessionId, argument);
  return true;
}

async function runGoal(run: SlashRun, argument: string): Promise<boolean | undefined> {
  const { deps } = run;
  if (!argument) {
    deps.openGoalDialog();
    return true;
  }
  if (deps.draftMode) {
    const accepted = await deps.submit(argument, { displayText: argument, goalCommand: argument });
    return accepted === true ? undefined : false;
  }
  let result = asRecord(await commandCapability<unknown>(run, 'goalControl', [{ command: argument }]));
  // A stalled Goal is the user's to replace: the runtime answers a new Goal
  // with the stalled one, and the same command goes again once they agree.
  const stalled = result?.code === GOAL_REPLACE_REQUIRED ? asRecord(result.goal) : null;
  if (stalled) {
    const replace = await confirmAction(
      `${t('Replace the current goal?')}\n${t('{{objective}} ({{status}}) will be replaced by the new goal.', {
        objective: confirmText(String(stalled.objective || '')),
        status: goalStatusLabel(stalled as GoalSnapshot),
      })}`,
      { danger: true, confirmLabel: t('Replace') }
    );
    if (!replace) return false;
    result = asRecord(
      await commandCapability<unknown>(run, 'goalControl', [
        { command: argument, replace: true, expectedGoalId: String(stalled.id || '') },
      ])
    );
  }
  if (!run.failed) deps.showNotice(String(result?.message || t('Goal updated.')));
  return undefined;
}

// The button and the command make the same decision: no dialog restating the
// readings, the carry starts at once. A refused carry keeps the draft.
async function runInherit(run: SlashRun, inherit: () => Promise<boolean>): Promise<boolean | undefined> {
  const { deps } = run;
  if (deps.draftMode) {
    deps.setAttachmentError(t('Start the task with a message before running this command.'));
    return false;
  }
  const inherited = await deps.invokeResult(inherit);
  return inherited === true ? undefined : false;
}

async function runAutoClear(run: SlashRun, argument: string) {
  const value = argument.toLowerCase();
  const statusQuery = STATUS_ARGUMENTS.includes(value);
  let patch: Record<string, unknown> = { duration: value };
  if (value === 'on' || value === 'enable' || value === 'enabled') patch = { enabled: true };
  else if (value === 'off' || value === 'disable' || value === 'disabled') patch = { enabled: false };
  const status = asRecord(
    await commandCapability<unknown>(run, statusQuery ? 'getAutoClear' : 'setAutoClear', statusQuery ? [] : [patch])
  );
  if (run.failed) return;
  const enabled = Boolean(status?.enabled);
  const label = String(status?.label ?? '');
  run.deps.showNotice(autoClearNotice(Boolean(status?.unlimited), enabled, label));
}

function autoClearNotice(unlimited: boolean, enabled: boolean, label: string): string {
  if (unlimited) return enabled ? t('Auto-clear on · unlimited') : t('Auto-clear off · unlimited');
  if (label) {
    return enabled ? t('Auto-clear on · idle {{label}}', { label }) : t('Auto-clear off · idle {{label}}', { label });
  }
  return enabled ? t('Auto-clear on') : t('Auto-clear off');
}

async function runOutputStyle(run: SlashRun, argument: string) {
  const statusOnly = STATUS_ARGUMENTS.includes(argument.toLowerCase());
  const value = await commandCapability<unknown>(
    run,
    statusOnly ? 'getOutputStyle' : 'setOutputStyle',
    statusOnly ? [] : [argument]
  );
  if (run.failed) return;
  const result = asRecord(value);
  const current = asRecord(result?.current);
  run.deps.showNotice(
    t('Output style: {{name}}', {
      name: String(current?.label || current?.id || result?.configured || result?.label || result?.id || argument),
    })
  );
}

async function runTheme(run: SlashRun, argument: string) {
  const statusOnly = STATUS_ARGUMENTS.includes(argument.toLowerCase());
  const value = await commandCapability<unknown>(
    run,
    statusOnly ? 'getTheme' : 'setTheme',
    statusOnly ? [] : [argument, { persist: true }]
  );
  if (run.failed) return;
  const result = asRecord(value);
  run.deps.showNotice(t('Theme: {{name}}', { name: String(result?.label || result?.id || value || argument) }));
}

async function runEffort(run: SlashRun, argument: string) {
  const next = await commandCapability<unknown>(run, 'setEffort', [argument]);
  if (!run.failed) {
    run.deps.showNotice(
      t('Effort set to {{value}}', { value: modelRouteDisplayParts('', String(next || argument)).effort })
    );
  }
}

async function runUsage(run: SlashRun, argument: string) {
  if (['refresh', '--refresh', '-r', 'true'].includes(argument.toLowerCase())) {
    await commandCapability(run, 'getUsageDashboard', [{ refresh: true }]);
  }
  run.deps.onOpenCommandSurface('stats');
}

export function parseFastArgument(argument: string, current: boolean): RouteSpeed | null {
  const value = argument.toLowerCase();
  if (!value) return current ? 'standard' : 'fast';
  if (['1', 'true', 'yes', 'on', 'enable', 'enabled'].includes(value)) return 'fast';
  if (['0', 'false', 'no', 'off', 'disable', 'disabled'].includes(value)) return 'standard';
  if (value === 'ultra') return 'ultrafast';
  return null;
}

async function runFast(run: SlashRun, argument: string): Promise<boolean | undefined> {
  const { deps } = run;
  const speed = parseFastArgument(argument, deps.fast);
  if (speed === null) {
    deps.setAttachmentError(t('Usage: {{usage}}', { usage: '/fast [on|off|ultra]' }));
    return false;
  }
  const offersTier = deps.ultrafastCapable?.() === true;
  if (speed === 'ultrafast' && !offersTier) {
    deps.setAttachmentError(t('Ultrafast is not available for the current model.'));
    return false;
  }
  const nextFast = speed !== 'standard';
  const route = speedRouteFields(speed, deps.modelParameters || {}, offersTier);
  const selection = modelSelection(deps, { fast: nextFast, modelParameters: route.modelParameters });
  if (deps.draftMode && deps.onDraftModelSelection && deps.provider && deps.model) {
    deps.onDraftModelSelection(selection);
  } else if (offersTier && deps.provider && deps.model) {
    const next = await deps.invokeResult(() =>
      window.mixdogDesktop.setModelRoute(selection, deps.sessionId || undefined)
    );
    if (next === undefined) return false;
    if (!deps.sessionId) deps.applySnapshot(next);
    deps.onRoutePreferenceApplied?.(selection);
  } else {
    const next = await deps.invokeResult(() => window.mixdogDesktop.setFast(nextFast, deps.sessionId || undefined));
    if (next === undefined) return false;
    if (!deps.sessionId) deps.applySnapshot(next);
    if (deps.provider && deps.model) deps.onRoutePreferenceApplied?.(selection);
  }
  deps.showNotice(
    speed === 'ultrafast' ? t('Ultrafast mode on') : speed === 'fast' ? t('Fast mode on') : t('Fast mode off')
  );
  return undefined;
}

// /persistent turns Persistent reasoning on for the current model, or, while it is in effect (Auto not replacing it),
// off to the model's default level. It reads the route as the pickers show it, a pick still on its way included, and
// previews its own change the same way, so a pick and the command, in either order, build on each other.
async function runPersistent(run: SlashRun): Promise<boolean | undefined> {
  const { deps } = run;
  const state = deps.routeEffort?.() ?? null;
  if (!state || !offersPersistent(state.values)) {
    deps.setAttachmentError(t('Persistent is not available for the current model.'));
    return false;
  }
  const on = persistentInEffect(state);
  const next = on ? defaultEffortLevel(state.values.filter((value) => !isPersistentEffort(value))) : PERSISTENT_EFFORT;
  const sessionId = deps.draftMode ? '' : deps.sessionId;
  if (!sessionId) {
    await commandCapability(run, 'setEffort', [next]);
  } else {
    // The preview changes the effort alone; speed, context and the rest show as the session stores them.
    const shown = shownModelSelection(sessionId, modelSelection(deps, {}));
    const token = beginModelSelection(sessionId, shown, {
      provider: shown.provider,
      model: shown.model,
      effort: next,
      ...(hostRouteAutoEffort() ? { effortAuto: false } : {}),
    });
    let mark: DesktopStreamPosition | null = null;
    try {
      await commandCapability(run, 'setEffort', [next]);
      if (!run.failed) mark = await streamMarkAfterCall(sessionId);
    } finally {
      settleModelSelection(sessionId, token, mark);
    }
  }
  if (!run.failed) deps.showNotice(on ? t('Persistent mode off') : t('Persistent mode on'));
  return undefined;
}

async function findPreset(run: SlashRun, argument: string) {
  const held = await readHeldCapability('listPresets');
  const presetValue = held ? held.value : await commandCapability<unknown>(run, 'listPresets');
  let presetSource: unknown[] = [];
  if (Array.isArray(presetValue)) presetSource = presetValue;
  else if (Array.isArray(asRecord(presetValue)?.presets)) presetSource = asRecord(presetValue)?.presets as unknown[];
  const wanted = argument.toLowerCase();
  return presetSource
    .map(asRecord)
    .find(
      (entry) =>
        entry && (String(entry.id || '').toLowerCase() === wanted || String(entry.name || '').toLowerCase() === wanted)
    );
}

async function runModel(run: SlashRun, argument: string): Promise<boolean | undefined> {
  const { deps } = run;
  if (argument.toLowerCase() === 'refresh') {
    const models = await deps.invokeResult(() => window.mixdogDesktop.listProviderModels({ quick: false }));
    if (models === undefined) return false;
    deps.onOpenSettings('model');
    return true;
  }
  const preset = await findPreset(run, argument);
  if (preset) {
    await commandCapability(run, 'setModel', [preset.id || preset.name]);
    return !run.failed;
  }
  const models = (await deps.invokeResult(() => window.mixdogDesktop.listProviderModels({ quick: false }))) || [];
  const normalized = argument.toLowerCase();
  const match = models.find(
    (entry) =>
      `${entry.provider}:${entry.model}`.toLowerCase() === normalized ||
      entry.model.toLowerCase() === normalized ||
      entry.display.toLowerCase() === normalized
  );
  if (!match) {
    deps.setAttachmentError(t('Model not found: {{name}}', { name: argument }));
    return false;
  }
  const selection = { provider: match.provider, model: match.model };
  if (deps.draftMode && deps.onDraftModelSelection) {
    deps.onDraftModelSelection(selection);
    return true;
  }
  const sessionId = deps.sessionId;
  if (!sessionId) return false;
  const next = await deps.invokeResult(() => window.mixdogDesktop.setModelRoute(selection, sessionId));
  if (next === undefined) return false;
  deps.applySnapshot(next);
  const sameModel = match.provider === deps.provider && match.model === deps.model;
  deps.onRoutePreferenceApplied?.(selection, sameModel ? undefined : { modelChoice: true });
  return undefined;
}
