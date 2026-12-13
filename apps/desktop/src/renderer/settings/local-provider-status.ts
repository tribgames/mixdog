import { useMemo } from 'react';
import { record } from '../record-utils';
import type { RecordValue } from './capability-data';

export function localProviderFileSize(bytes: unknown): string {
  const value = Number(bytes);
  if (!Number.isFinite(value) || value <= 0) return '';
  return `${(value / 1_000_000_000).toFixed(1)} GB`;
}

export function localProviderInstallations(status: RecordValue): RecordValue[] {
  return Array.isArray(status.installations) ? status.installations.map(record) : [];
}

export function localProviderInstallation(status: RecordValue, phase: string, modelId?: string): RecordValue {
  return (
    localProviderInstallations(status).find(
      (entry) => entry.phase === phase && entry.state === 'running' && (!modelId || entry.modelId === modelId)
    ) || {}
  );
}

/** A runtime job the Info runtime line owns (the user's update, the move to the
 *  pinned build); a first-time `pinned_install` keeps its table row and header progress. */
export function runtimeLineJob(installation: RecordValue): boolean {
  return (
    installation.phase === 'runtime' && (installation.kind === 'user_update' || installation.kind === 'pin_migration')
  );
}

/** A running or cancelling job still owns its model and blocks new operations. */
export function installationActive(installation: RecordValue): boolean {
  return ['running', 'cancelling'].includes(String(installation.state));
}

export function installationPercent(installation: RecordValue): number | null {
  const value = installation.percent;
  return typeof value === 'number' && Number.isFinite(value) ? Math.max(0, Math.min(100, Math.round(value))) : null;
}

/** Progress comes from the same feature-state entry as the header switch. */
export function useLocalProviderStatus(entry?: unknown): RecordValue {
  return useMemo(() => record(entry), [entry]);
}
