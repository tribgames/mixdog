import { ArrowUp, RefreshCw } from 'lucide-react';
import type { ReactNode } from 'react';

import type { DesktopGitStatus } from '../shared/contract';
import { t } from './i18n';
import { repositoryBusyReason } from './source-control-actions';

interface SourceControlRemoteAction {
  key: string;
  runKey: string;
  verb: string;
  target: string;
  label: string;
  reason: string;
  blocked: boolean;
  icon: ReactNode;
  perform(): void;
}

export function sourceControlRemoteActions({
  status,
  busy,
  canFetch,
  canPush,
  missingChannel,
  onFetch,
  onPush,
}: {
  status: DesktopGitStatus | null | undefined;
  busy: string;
  canFetch: boolean;
  canPush: boolean;
  missingChannel(label: string): string;
  onFetch(): void;
  onPush(): void;
}) {
  const remoteName = status?.remote === false ? '' : status?.remoteName?.trim() || '';
  const aheadCount = status?.ahead ?? 0;
  const behindCount = status?.behind ?? 0;
  // Shared gate for every remote action: a running action, an unfinished
  // Git operation, a missing channel, then a missing remote — in that order.
  const remoteGate = (capable: boolean, action: string, verb: string): string => {
    const busyReason = repositoryBusyReason(busy, status);
    if (busyReason) return busyReason;
    if (!capable) return missingChannel(action);
    return status?.remote ? '' : t('Add a remote before {{value0}}', { value0: verb });
  };
  const fetchReason = remoteGate(canFetch, t('Fetching'), t('fetching'));
  const fetchEntry: SourceControlRemoteAction = {
    key: 'fetch',
    runKey: 'fetch',
    verb: t('Git remote: Fetch'),
    target: remoteName,
    label: remoteName ? t('Git remote: Fetch {{name}}', { name: remoteName }) : t('Git remote: Fetch'),
    reason: fetchReason,
    blocked: Boolean(fetchReason),
    icon: <RefreshCw size={14} aria-hidden="true" />,
    perform: onFetch,
  };
  let pushReason = remoteGate(canPush, t('Pushing'), t('pushing'));
  if (!pushReason && status?.detached) pushReason = t('Cannot push a detached HEAD');
  const pushEntry: SourceControlRemoteAction = {
    key: 'push',
    runKey: 'push',
    verb: t('Push'),
    target: remoteName,
    label: remoteName ? t('Push {{value0}}', { value0: remoteName }) : t('Push'),
    reason: pushReason,
    blocked: Boolean(pushReason),
    icon: <ArrowUp size={14} aria-hidden="true" />,
    perform: onPush,
  };
  let rowPushReason = pushReason;
  if (!rowPushReason && !status?.upstream) rowPushReason = t('Publish the branch before pushing');

  return {
    remoteName,
    aheadCount,
    behindCount,
    fetchEntry,
    pushEntry,
    rowPushReason,
    rowPushBlocked: Boolean(rowPushReason),
  };
}
