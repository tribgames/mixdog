import { CalendarClock, IdCard } from 'lucide-react';
import { useId, useState } from 'react';

import { agentIdOfHomeSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import type { DesktopApi } from '../shared/contract';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { type AgentProfileApi, AgentProfilePane } from './AgentProfilePane';
// The panel's chunk warms the profile when a bot tab turns active (use-app-workbench-views).
export { prefetchAgentProfile } from './AgentProfilePane';
import { setAgentPanelTab, useAgentPanelTab } from './agent-panel-tab';
import { showDesktopToast, showLocalizedErrorToast } from './notifications';
import { record, rows } from './record-utils';
import { type RoutineRow, routineRows, type WebhookRoutineRow, webhookRoutineRows } from './routines-model';
import { describeSchedule } from './schedule-words';
import { webhookSourceLabel } from './WebhooksView';
import { RoutineItem, type RowControls, relativeTime } from './routine-list-item';
import { useSidebarReferences } from './sidebar-reference-cache';
import { SidebarSectionToolbar } from './sidebar-section-toolbar';
import { useSidebarCapabilityRunner } from './use-sidebar-capability-runner';
import { emptyStateHost } from './empty-state-host';
import { Group } from './ui/group';
import { tabPanel } from './ui/segments';
import './routines.css';

type RoutinesApi = Partial<Pick<DesktopApi, 'invokeCapability'>>;

const ROUTINES_REFERENCE_KEYS = ['channelSetup'] as const;
const AGENT_PANEL_SECTIONS = [
  { id: 'profile', label: 'Profile', icon: IdCard },
  { id: 'routines', label: 'Routines', icon: CalendarClock },
] as const;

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
  return (
    <div className="agent-panel" hidden={!active || undefined}>
      <SidebarSectionToolbar
        label={t('Bot')}
        panels={ids}
        sections={AGENT_PANEL_SECTIONS}
        active={tab}
        onChange={setAgentPanelTab}
      />
      {/* Both tabs stay mounted (and loaded): switching only flips `hidden`. */}
      <div {...tabPanel(ids, 'profile')} className="agent-panel-view" hidden={tab !== 'profile' || undefined}>
        <AgentProfilePane sessionId={sessionId} active={active} shown={tab === 'profile'} api={api} leafId={leafId} />
      </div>
      <div {...tabPanel(ids, 'routines')} className="agent-panel-view" hidden={tab !== 'routines' || undefined}>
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
      showLocalizedErrorToast(reason, {
        scope: `routines:run:${name}`,
        fallback: t('Couldn\'t run "{{name}}".', { name }),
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
            <Group title={`${t('Schedules')} ${schedules.length}`}>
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
            </Group>
          )}
          {webhooks.length > 0 && (
            <Group title={`${t('Webhooks')} ${webhooks.length}`}>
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
            </Group>
          )}
        </>
      )}
    </div>
  );
}
