import { type KeyboardEvent, type ReactNode, useId, useState } from 'react';

import { agentIdOfHomeSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import type { DesktopApi } from '../shared/contract';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { type AgentProfileApi, AgentProfilePane } from './AgentProfilePane';
// The panel's chunk warms the profile when a bot tab turns active (use-app-workbench-views).
export { prefetchAgentProfile } from './AgentProfilePane';
import { setAgentPanelTab, useAgentPanelTab } from './agent-panel-tab';
import { wrappedNavigationIndex } from './list-navigation';
import { showDesktopToast } from './notifications';
import { scheduleErrorText } from './schedule-error-text';
import { codedErrorCode } from '../shared/coded-error';
import { record, rows } from './record-utils';
import { type RoutineRow, routineRows, type WebhookRoutineRow, webhookRoutineRows } from './routines-model';
import { describeSchedule } from './SchedulesView';
import { webhookSourceLabel } from './WebhooksView';
import { RoutineItem, type RowControls, relativeTime } from './routine-list-item';
import { useSidebarReferences } from './sidebar-reference-cache';
import { useSidebarCapabilityRunner } from './use-sidebar-capability-runner';
import { emptyStateHost } from './empty-state-host';
import './settings/settings.css';
import './routines.css';

type RoutinesApi = Partial<Pick<DesktopApi, 'invokeCapability'>>;

const ROUTINES_REFERENCE_KEYS = ['channelSetup'] as const;
const AGENT_PANEL_TABS = ['profile', 'routines'] as const;

function scheduleDetail(row: RoutineRow): string {
  const cadence = describeSchedule(row.source);
  if (row.pausedAfter !== null) return t('Paused after {{n}} failures in a row', { n: row.pausedAfter });
  if (!row.enabled) return t('{{cadence}} · Paused', { cadence });
  if (row.nextAt !== null) return t('{{cadence}} · Next {{time}}', { cadence, time: relativeTime(row.nextAt) });
  return cadence;
}

function webhookDetail(row: WebhookRoutineRow): string {
  if (row.pausedAfter !== null) return t('Paused after {{n}} failures in a row', { n: row.pausedAfter });
  if (row.eventAt === null) return t('No events');
  return t('{{source}} events · Latest {{time}}', {
    source: webhookSourceLabel(row.parser),
    time: relativeTime(row.eventAt),
  });
}

function ScheduleItem({ row, ...controls }: RowControls & { row: RoutineRow }) {
  const detail = scheduleDetail(row);
  return (
    <RoutineItem {...controls} name={row.name} enabled={row.enabled} last={row.last} detail={detail} health={row} />
  );
}

function WebhookItem({ row, ...controls }: RowControls & { row: WebhookRoutineRow }) {
  const detail = webhookDetail(row);
  return (
    <RoutineItem
      {...controls}
      name={row.name}
      enabled={row.enabled}
      last={row.last}
      detail={detail}
      health={row}
      runBlocked={row.hasPayload ? '' : t('No payload received yet.')}
    />
  );
}

/** One kind's rows; the caller leaves out a kind with none. */
function RoutineSection({ title, count, children }: { title: string; count: number; children: ReactNode }) {
  return (
    <section className="conn-group">
      <div className="conn-group-head">
        <h4>
          {title}
          <span>{count}</span>
        </h4>
      </div>
      <div className="conn-list">{children}</div>
    </section>
  );
}

/** A home thread's agent panel: Profile · Routines tabs over the profile
 *  (AgentProfilePane.tsx) and the routines below. The tab is remembered. */
export function AgentPanel({
  sessionId,
  active,
  api = window.mixdogDesktop,
  leafId,
}: {
  sessionId: string;
  active: boolean;
  api?: RoutinesApi & AgentProfileApi;
  /** The pane whose dock header carries the profile's ⋯ actions. */
  leafId?: string;
}) {
  const tab = useAgentPanelTab();
  const ids = useId();
  // One Tab stop on the selected tab; the arrows, Home and End switch tabs and carry focus along.
  const switchByKey = (event: KeyboardEvent<HTMLButtonElement>) => {
    const delta = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0;
    if (!delta && event.key !== 'Home' && event.key !== 'End') return;
    event.preventDefault();
    const index = wrappedNavigationIndex(event.key, AGENT_PANEL_TABS.indexOf(tab), AGENT_PANEL_TABS.length, delta);
    const next = AGENT_PANEL_TABS[index];
    setAgentPanelTab(next);
    document.getElementById(`${ids}-${next}-tab`)?.focus();
  };
  return (
    <div className="agent-panel" hidden={!active || undefined}>
      <div className="agent-panel-tabs" role="tablist" aria-label={t('Bot')}>
        {AGENT_PANEL_TABS.map((id) => (
          <button
            key={id}
            id={`${ids}-${id}-tab`}
            type="button"
            role="tab"
            aria-selected={tab === id}
            aria-controls={`${ids}-${id}`}
            tabIndex={tab === id ? 0 : -1}
            onClick={() => setAgentPanelTab(id)}
            onKeyDown={switchByKey}
          >
            {id === 'profile' ? t('Profile') : t('Routines')}
          </button>
        ))}
      </div>
      {/* Both tabs stay mounted (and loaded): switching only flips `hidden`. */}
      <div
        id={`${ids}-profile`}
        role="tabpanel"
        aria-labelledby={`${ids}-profile-tab`}
        className="agent-panel-view"
        hidden={tab !== 'profile' || undefined}
      >
        <AgentProfilePane
          key={sessionId}
          sessionId={sessionId}
          active={active}
          shown={tab === 'profile'}
          api={api}
          leafId={leafId}
        />
      </div>
      <div
        id={`${ids}-routines`}
        role="tabpanel"
        aria-labelledby={`${ids}-routines-tab`}
        className="agent-panel-view"
        hidden={tab !== 'routines' || undefined}
      >
        <RoutinesPane sessionId={sessionId} active={active} api={api} />
      </div>
    </div>
  );
}

export function RoutinesPane({
  sessionId,
  active,
  api = window.mixdogDesktop,
}: {
  sessionId: string;
  active: boolean;
  api?: RoutinesApi;
}) {
  const { values, loading, completeMutation } = useSidebarReferences(api, ROUTINES_REFERENCE_KEYS, active);
  const { pending, run } = useSidebarCapabilityRunner({ api, completeMutation, toastScope: 'routines' });
  // `${kind}:${name}` of the run this tile started and still waits on.
  const [runningKey, setRunningKey] = useState('');
  const agentId = agentIdOfHomeSession(sessionId);
  const setup = record(values.channelSetup);
  const schedules = routineRows(rows(setup.schedules), agentId);
  const webhooks = webhookRoutineRows(rows(setup.webhooks), agentId);
  const runNow = async (capability: 'runScheduleNow' | 'runWebhookNow', name: string) => {
    if (!api?.invokeCapability || runningKey) return;
    setRunningKey(`${capability}:${name}`);
    try {
      await api.invokeCapability({ capability, args: [name] });
      showDesktopToast(t('"{{name}}" finished. Its result is in this chat.', { name }), 'success');
    } catch (reason) {
      // A coded refusal is worded by its code; any other failure is raw text.
      showDesktopToast(scheduleErrorText(reason), 'error', {
        scope: `routines:run:${name}`,
        headline: Boolean(codedErrorCode(reason)),
      });
    } finally {
      setRunningKey('');
      void completeMutation(capability);
    }
  };
  const busy = Boolean(pending);
  return (
    <div className="routines-pane" hidden={!active || undefined}>
      {loading ? (
        <InitialSurface />
      ) : !schedules.length && !webhooks.length ? (
        <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
          {t('No routines.')}
        </p>
      ) : (
        <>
          {schedules.length > 0 && (
            <RoutineSection title={t('Schedules')} count={schedules.length}>
              {schedules.map((row) => (
                <ScheduleItem
                  key={row.name}
                  row={row}
                  running={runningKey === `runScheduleNow:${row.name}`}
                  busy={busy}
                  onToggle={(enabled) => void run('setScheduleEnabled', [row.name, enabled], 'toast')}
                  onRun={() => void runNow('runScheduleNow', row.name)}
                  onRetryDelivery={() => void run('retryRoutineDelivery', ['schedule', row.name], 'toast')}
                  onDelete={() => void run('deleteSchedule', [row.name], 'toast')}
                />
              ))}
            </RoutineSection>
          )}
          {webhooks.length > 0 && (
            <RoutineSection title={t('Webhooks')} count={webhooks.length}>
              {webhooks.map((row) => (
                <WebhookItem
                  key={row.name}
                  row={row}
                  running={runningKey === `runWebhookNow:${row.name}`}
                  busy={busy}
                  onToggle={(enabled) => void run('setWebhookEnabled', [row.name, enabled], 'toast')}
                  onRun={() => void runNow('runWebhookNow', row.name)}
                  onRetryDelivery={() => void run('retryRoutineDelivery', ['webhook', row.name], 'toast')}
                  onDelete={() => void run('deleteWebhook', [row.name], 'toast')}
                />
              ))}
            </RoutineSection>
          )}
        </>
      )}
    </div>
  );
}
