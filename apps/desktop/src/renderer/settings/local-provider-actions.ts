import { useState } from 'react';
import type { PanelContext } from './capability-data';

export type LocalProviderActions = ReturnType<typeof useLocalProviderActions>;

type LocalProviderCapability =
  | 'checkLocalProviderRuntimeUpdate'
  | 'installLocalProviderRuntimeUpdate'
  | 'revertLocalProviderRuntime'
  | 'cancelLocalProviderInstallation'
  | 'discardLocalProviderInstallation'
  | 'startLocalProviderInstallation'
  | 'setLocalProviderIdleTtl'
  | 'getLocalProviderModelDetails'
  | 'startLocalProviderModelMaintenance'
  | 'deleteLocalProviderModel'
  | 'setLocalProviderContext';

type LocalProviderAnswer = { ok: true; result: unknown } | { ok: false; failure: unknown };

// A paused user update resumes through the runtime installation slot.
const RUNTIME_COMMANDS: Record<
  'check' | 'update' | 'resume' | 'revert' | 'stop',
  (jobId: string) => [LocalProviderCapability, unknown[]]
> = {
  check: () => ['checkLocalProviderRuntimeUpdate', []],
  update: () => ['installLocalProviderRuntimeUpdate', []],
  resume: () => ['startLocalProviderInstallation', ['runtime']],
  revert: () => ['revertLocalProviderRuntime', []],
  stop: (jobId) => ['cancelLocalProviderInstallation', [jobId]],
};

export type LocalRuntimeCommand = keyof typeof RUNTIME_COMMANDS;

export function useLocalProviderActions(run: PanelContext['run'], pending: PanelContext['pending']) {
  const [working, setWorking] = useState(false);
  const [error, setError] = useState('');
  const attempt = async (capability: LocalProviderCapability, args: unknown[]): Promise<LocalProviderAnswer> => {
    setWorking(true);
    try {
      const result = await run(capability, args, 'local-provider-operation', true, false, 'throw');
      if (result === undefined) throw new Error('Local Provider operation did not complete.');
      return { ok: true, result };
    } catch (failure) {
      return { ok: false, failure };
    } finally {
      setWorking(false);
    }
  };
  const invoke = async (capability: LocalProviderCapability, args: unknown[]) => {
    if (working || pending) return;
    setError('');
    const answer = await attempt(capability, args);
    if (answer.ok) return answer.result;
    setError(answer.failure instanceof Error ? answer.failure.message : String(answer.failure));
  };
  return {
    busy: working || Boolean(pending),
    error,
    /** A runtime update command; its caller words the failure, so it never reaches the shared raw `error`. */
    runtime: async (command: LocalRuntimeCommand, jobId = ''): Promise<LocalProviderAnswer | null> =>
      working || pending ? null : attempt(...RUNTIME_COMMANDS[command](jobId)),
    cancel: (jobId: string) => void invoke('cancelLocalProviderInstallation', [jobId]),
    discard: (phase: string, modelId?: string) =>
      void invoke('discardLocalProviderInstallation', phase === 'runtime' ? [phase] : [phase, modelId]),
    resume: (phase: string, modelId?: string) => {
      if (phase === 'verify' || phase === 'repair') {
        void invoke('startLocalProviderModelMaintenance', [modelId, phase]);
        return;
      }
      void invoke('startLocalProviderInstallation', phase === 'model' ? [phase, modelId] : [phase]);
    },
    setIdleTtl: (seconds: number) => void invoke('setLocalProviderIdleTtl', [seconds]),
    setContext: (modelId: string, tokens: number | null) => invoke('setLocalProviderContext', [modelId, tokens]),
    details: (modelId: string) => invoke('getLocalProviderModelDetails', [modelId]),
    maintain: (modelId: string, operation: 'verify' | 'repair') =>
      void invoke('startLocalProviderModelMaintenance', [modelId, operation]),
    deleteModel: (confirmationToken: string) => void invoke('deleteLocalProviderModel', [confirmationToken]),
  };
}
