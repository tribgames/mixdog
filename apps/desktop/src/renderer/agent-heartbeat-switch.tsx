// A bot's profile: its "Regular check-ins" switch and "Check-in interval"
// picker (getHeartbeatSettings / setHeartbeatEnabled / setHeartbeatInterval).
import { useEffect, useRef, useState } from 'react';
import { MIXY_AGENT_ID } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import {
  DEFAULT_HEARTBEAT_INTERVAL_MINUTES,
  HEARTBEAT_INTERVAL_CHOICES,
  normalizeHeartbeatIntervalMinutes,
} from '../shared/core-src/runtime/shared/heartbeat-interval.mjs';
import type { DesktopApi } from '../shared/contract';
import { ErrorNotice, errorMessageText } from './ErrorNotice';
import { t } from './i18n';
import { OpenSelect } from './OpenSelect';
import { record } from './record-utils';
import { subscribeSetupChanges } from './setup-change-refresh';
import { subscribeHeartbeatSetting } from './settings/capability-data';
import { CompactSwitch } from './settings/capability-controls';

const INTERVAL_LABELS: Record<number, () => string> = {
  30: () => t('30 minutes'),
  60: () => t('1 hour'),
  120: () => t('2 hours'),
  240: () => t('4 hours'),
};

export const HEARTBEAT_INTERVAL_OPTIONS = () =>
  HEARTBEAT_INTERVAL_CHOICES.map((minutes) => ({ value: String(minutes), label: INTERVAL_LABELS[minutes]() }));

export type HeartbeatSwitchApi = Partial<Pick<DesktopApi, 'invokeCapability'>>;

export function HeartbeatSwitch({
  api,
  agentId,
  active,
}: {
  api: HeartbeatSwitchApi | undefined;
  agentId: string;
  active: boolean;
}) {
  const mixy = agentId === MIXY_AGENT_ID;
  const [enabled, setEnabled] = useState(false);
  const [intervalMinutes, setIntervalMinutes] = useState(DEFAULT_HEARTBEAT_INTERVAL_MINUTES);
  const [busy, setBusy] = useState(false);
  // Read sequence: only the newest read may land, and a local write supersedes pending ones.
  const reads = useRef(0);
  // Write sequence: invalidates an in-flight write when switching bots or unmounting.
  const writes = useRef(0);
  const lastAgent = useRef(agentId);
  const [error, setError] = useState('');
  useEffect(
    () => () => {
      writes.current += 1;
    },
    []
  );
  useEffect(() => {
    if (lastAgent.current !== agentId) {
      lastAgent.current = agentId;
      reads.current += 1;
      writes.current += 1;
      setEnabled(false);
      setIntervalMinutes(DEFAULT_HEARTBEAT_INTERVAL_MINUTES);
      setBusy(false);
      setError('');
    }
    if (!active || !api?.invokeCapability) return;
    let live = true;
    const read = () => {
      const mine = ++reads.current;
      api
        .invokeCapability?.({ capability: 'getHeartbeatSettings', args: [agentId] })
        .then((result) => {
          if (!live || mine !== reads.current) return;
          const value = record(record(result).value);
          setEnabled(value.heartbeat === true);
          setIntervalMinutes(normalizeHeartbeatIntervalMinutes(value.intervalMinutes));
        })
        .catch((reason: unknown) => {
          if (live && mine === reads.current) setError(errorMessageText(reason));
        });
    };
    read();
    // Another surface or host may change this setting while this pane stays open;
    // updates arrive via the heartbeat listener or the setup-change broadcast.
    const stops = [subscribeHeartbeatSetting(read), subscribeSetupChanges(read)];
    return () => {
      live = false;
      for (const stop of stops) stop();
    };
  }, [api, agentId, active]);
  const write = async (capability: 'setHeartbeatEnabled' | 'setHeartbeatInterval', value: boolean | number) => {
    setBusy(true);
    setError('');
    const ticket = ++writes.current;
    reads.current += 1;
    try {
      const result = await api?.invokeCapability?.({ capability, args: [value, agentId] });
      if (writes.current !== ticket) return;
      reads.current += 1;
      const saved = record(record(result).value);
      if (capability === 'setHeartbeatEnabled') {
        setEnabled(typeof saved.heartbeat === 'boolean' ? saved.heartbeat : (value as boolean));
        if (saved.intervalMinutes !== undefined) {
          setIntervalMinutes(normalizeHeartbeatIntervalMinutes(saved.intervalMinutes));
        }
      } else {
        setIntervalMinutes(
          saved.intervalMinutes !== undefined
            ? normalizeHeartbeatIntervalMinutes(saved.intervalMinutes)
            : (value as number)
        );
        if (typeof saved.heartbeat === 'boolean') setEnabled(saved.heartbeat);
      }
    } catch (reason) {
      if (writes.current === ticket) setError(errorMessageText(reason));
    } finally {
      if (writes.current === ticket) setBusy(false);
    }
  };
  const title = t('Regular check-ins');
  const intervalTitle = t('Check-in interval');
  const description = mixy
    ? t('Regularly checks your bots and sessions and lets you know only when something needs attention.')
    : t(
        "Regularly checks this bot's sessions and routines and lets you know in this bot's chat only when something needs attention."
      );
  return (
    <section className="agent-create-section agent-profile-heartbeat">
      <div className="connector-switch-row" data-heartbeat-switch="true">
        <span className="connector-switch-name">
          <b>{title}</b>
          <small>{description}</small>
        </span>
        <CompactSwitch
          key={agentId}
          label={title}
          checked={enabled}
          disabled={busy}
          onChange={(next) => void write('setHeartbeatEnabled', next)}
        />
      </div>
      <div className="agent-profile-heartbeat-interval" data-heartbeat-interval="true" data-dim={!enabled || undefined}>
        <span className="connector-switch-name">{intervalTitle}</span>
        <OpenSelect
          className="settings-select"
          ariaLabel={intervalTitle}
          value={String(intervalMinutes)}
          disabled={!enabled || busy}
          options={HEARTBEAT_INTERVAL_OPTIONS()}
          onChange={(value) => {
            const minutes = Number(value);
            if (minutes !== intervalMinutes) void write('setHeartbeatInterval', minutes);
          }}
        />
      </div>
      {error && <ErrorNotice error={error} />}
    </section>
  );
}
