import { RefreshCw } from 'lucide-react';
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import { type AcpAgentGroup, type AcpAgentStatus, acpAgentGroups, acpAgentsOf } from '../acp-agent-status';
import { ErrorNotice, screenNoticeText } from '../ErrorNotice';
import { t } from '../i18n';
import { ProviderIcon, providerDisplayName } from '../provider-display';
import { type ProviderAccountPool, type ProviderAccountSource, ProviderAccountsList } from '../ProviderAccountsList';
import { record } from '../record-utils';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import { useSection } from '../section-store';
import {
  getUsageDashboardSnapshot,
  refreshUsageDashboard,
  refreshUsageDashboardAfterAuth,
} from '../usage-dashboard-store';
import { SlotProgress } from './built-in-install-progress';
import { ListEmpty } from './capability-controls';
import {
  invalidateCapabilitySettings,
  type PanelContext,
  type RecordValue,
  type SettingsConfirmation,
} from './capability-data';
import { openExternalUrl } from './desktop-bridge';
import { subscribeModals, topNestedDialog } from './dialog-modality';
import { ExtensionItemRow, ExtensionNote, type ExtensionItemTone } from './extension-detail';
import {
  failureReasonSummary,
  OAuthLoginDialog,
  oauthWaitText,
  pasteErrorNotice,
  useOAuthLoginFlow,
} from './oauth-login-flow';
import { Button, IconButton } from '../ui/primitives';
import { Switch } from '../ui/switch';

/** A check, install or update the core is running for the agent. */
export const acpAgentRunning = (agent: AcpAgentStatus) =>
  agent.state === 'checking' || agent.state === 'installing' || agent.state === 'updating';

const reason = (error: unknown): string =>
  String((error as Error)?.message || error || '') || t('Something went wrong');

/** The agent's state in words: the status pill, its tone and what to do about it. A value the core left out
 *  leaves its sentence, never a blank in one. */
export function acpAgentWords(agent: AcpAgentStatus): { status: string; tone: ExtensionItemTone; description: string } {
  const values = { name: agent.label, command: agent.command, version: agent.version, minimum: agent.minimumVersion };
  switch (agent.state) {
    case 'ready':
      return {
        status: t('Ready'),
        tone: 'ok',
        description: agent.version ? t('Version {{version}}', values) : t('Version not reported'),
      };
    case 'installing':
      return {
        status: t('Installing…'),
        tone: 'muted',
        description: t('Downloading and installing {{name}}.', values),
      };
    case 'updating':
      return {
        status: t('Updating…'),
        tone: 'muted',
        description: t('Updating {{name}} to the newest version.', values),
      };
    case 'notInstalled': {
      // Mixdog installs this one itself: it is missing, never "not found" on this computer.
      if (agent.canInstall)
        return { status: t('Not installed'), tone: 'warn', description: t('{{name}} is not installed.', values) };
      let description = t('{{name}} was not found. Install it, then check again.', values);
      if (agent.command)
        description = t('The {{command}} command was not found. Install {{name}}, then check again.', values);
      return { status: t('Not found'), tone: 'warn', description };
    }
    case 'versionUnknown': {
      let description = t('{{name}} did not report its version. Update it, then check again.', values);
      if (agent.canInstall) description = t('{{name}} did not report its version.', values);
      else if (agent.command)
        description = t('{{command}} did not report its version. Update {{name}}, then check again.', values);
      return { status: t('Version unknown'), tone: 'warn', description };
    }
    case 'versionTooOld': {
      let description = agent.version
        ? t('{{name}} {{version}} is too old.', values)
        : t('A newer version of {{name}} is needed.', values);
      if (agent.minimumVersion) {
        description = agent.version
          ? t('{{name}} {{version}} is installed; {{minimum}} or later is needed.', values)
          : t('An older version of {{name}} is installed; {{minimum}} or later is needed.', values);
      }
      return { status: t('Update needed'), tone: 'warn', description };
    }
    case 'signedOut': {
      let description = t('Sign in to {{name}} in a terminal, then check again.', values);
      if (agent.canSignIn) description = t('Sign in to use {{name}} here.', values);
      else if (agent.command) description = t('Run {{command}} in a terminal to sign in, then check again.', values);
      return { status: t('Signed out'), tone: 'warn', description };
    }
    case 'unsupported':
      return {
        status: t('Not supported'),
        tone: 'muted',
        description: t('{{name}} does not run on this computer.', values),
      };
    case 'failed':
      return {
        status: t('Failed'),
        tone: 'danger',
        description: agent.message || t('{{name}} did not start.', values),
      };
    // An earlier step of the agent is not done: the core says which, and leaves this one alone until it is.
    case 'waiting':
      return { status: t('Waiting…'), tone: 'muted', description: agent.message || t('Waiting…') };
    case 'noModels':
      return {
        status: t('No models'),
        tone: 'danger',
        description: t('No models are available.'),
      };
    case 'checking':
      return {
        status: t('Checking…'),
        tone: 'muted',
        description: agent.command ? t('Looking for {{command}}…', values) : t('Looking for {{name}}…', values),
      };
    case 'off':
      return {
        status: t('Not checked'),
        tone: 'muted',
        description: t('Not checked yet. Check again to look for it.'),
      };
    default:
      return {
        status: t('Not understood'),
        tone: 'warn',
        description: agent.reportedState
          ? t('This version of Mixdog does not understand the state "{{state}}". Check again, or update Mixdog.', {
              state: agent.reportedState,
            })
          : t('No state was reported for {{name}}. Check again, or update Mixdog.', values),
      };
  }
}

/** Whether `version` is a later `major.minor.patch` than `than`; false where either is not one. */
function newerThan(version: string, than: string): boolean {
  const parts = (text: string) => /^(\d+)\.(\d+)\.(\d+)/.exec(text)?.slice(1).map(Number);
  const [left, right] = [parts(version), parts(than)];
  if (!left || !right) return false;
  const differs = left.findIndex((part, index) => part !== right[index]);
  return differs >= 0 && left[differs] > right[differs];
}

/** The install or update that failed last, said beside the state it left. */
export function acpFaultLine(agent: AcpAgentStatus): string {
  if (!agent.lastError) return '';
  const message = { message: agent.lastError.message || t('No reason was given.') };
  return agent.lastError.action === 'install'
    ? t('Install failed: {{message}}', message)
    : t('Update failed: {{message}}', message);
}

/** What each Antigravity preset's sign-in is for, as its step of the agent's one sign-in. */
const SIGN_IN_STEP_TITLES: Readonly<Record<string, () => string>> = {
  'acp-antigravity': () => t('Google sign-in for Gemini models'),
  'acp-antigravity-cli': () => t('Google sign-in for Claude models'),
};

function signInStepTitle(member: AcpAgentStatus): string {
  return SIGN_IN_STEP_TITLES[member.provider]?.() ?? t('Sign in to {{name}}', { name: member.label });
}

/** Each Antigravity preset's state as its step of connecting the agent, the official server's (Gemini) first. */
export const ACP_CONNECT_STEPS: Readonly<Record<string, (description: string) => string>> = {
  'acp-antigravity': (description) => t('Gemini: {{description}}', { description }),
  'acp-antigravity-cli': (description) => t('Claude and GPT: {{description}}', { description }),
};

/** Why a sign-in step closed before it was done, in the words its flow left; empty for one that completed. */
function signInEnding(flow: RecordValue | null, error: string): string {
  const state = String(flow?.state || '');
  if (state === 'complete') return '';
  const raw = String(flow?.error || '').trim() || error.trim();
  if (state !== 'failed' && !raw) return t('The sign-in was closed before it finished.');
  const message = raw ? failureReasonSummary(raw) : '';
  return t('Sign-in failed: {{message}}', { message: message || t('No reason was given.') });
}

/** The one account an agent is signed in with, as a provider's roster: its usage is read from the usage dashboard row
 *  of any of the group's providers (preferring the CLI preset that reports the shared quota), and a refresh asks the
 *  core to read them again. */
function agentAccountSource(
  provider: string,
  usageProviders: string[],
  plan: string,
  onAfterRefresh?: () => void
): ProviderAccountSource {
  const read = async (): Promise<ProviderAccountPool> => {
    const { dashboard, refreshedAt } = getUsageDashboardSnapshot();
    // Every row, not `usageRows`: the agent's own reading also when a provider's row lists it (`sameQuotaAs`).
    const rows = record(dashboard).rows;
    const list = Array.isArray(rows) ? rows.map(record) : [];
    const row = usageProviders.map((id) => list.find((entry) => String(entry.id) === id)).find(Boolean);
    const windows = (Array.isArray(row?.windows) ? row.windows.map(record) : []).map((window) => ({
      label: String(window.label || ''),
      group: String(window.group || ''),
      usedPct: typeof window.usedPct === 'number' ? window.usedPct : null,
      resetAt: typeof window.resetAt === 'number' ? window.resetAt : null,
    }));
    const checkedAt = typeof row?.updatedAt === 'number' ? row.updatedAt : undefined;
    return {
      accounts: [
        {
          id: `${provider}:default`,
          // The agent tells the account's plan and no name: the plan stands where a provider's row says who it is.
          label: plan || t('Account 1'),
          authenticated: true,
          reauthRequired: false,
          // Once the dashboard has answered, an agent it shows no windows for has no reading (the core withdrew it
          // on a sign-out or another sign-in); before that, the last one stays painted.
          usage: windows.length || refreshedAt > 0 ? { windows, checkedAt } : null,
        },
      ],
      selectedId: `${provider}:default`,
      auto: false,
      policy: 'manual',
    };
  };
  return {
    read,
    update: async (change) => {
      if (change.refreshUsage === true) {
        await refreshUsageDashboard(window.mixdogDesktop, { force: true, providers: usageProviders });
        onAfterRefresh?.();
      }
      return read();
    },
  };
}

/** A connected agent as the provider account card of the one account it is signed in with. */
function AgentAccountCard({
  agent,
  usageProviders,
  disabled,
  onRefresh,
  onDisconnect,
  onSignIn,
}: {
  agent: AcpAgentStatus;
  usageProviders: string[];
  disabled: boolean;
  onRefresh(): void;
  onDisconnect(): void;
  /** Its sign-in again, which replaces the account across all usable steps. */
  onSignIn(): void;
}) {
  const mounted = useRef(true);
  const afterRefresh = useRef(onRefresh);
  afterRefresh.current = onRefresh;
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const usageKey = usageProviders.join('|');
  // biome-ignore lint/correctness/useExhaustiveDependencies: `usageKey` is `usageProviders`'s identity.
  const accounts = useMemo(
    () =>
      agentAccountSource(agent.provider, usageProviders, agent.plan, () => {
        if (mounted.current) afterRefresh.current();
      }),
    [agent.provider, usageKey, agent.plan]
  );
  const name = { name: agent.label };
  return (
    <div data-acp-member={agent.id}>
      <ProviderAccountsList
        provider={agent.provider}
        title={providerDisplayName(agent.provider)}
        source={accounts}
        renderActions={() =>
          agent.canSignOut && (
            <Button variant="quiet-danger" size="sm" disabled={disabled} onClick={onDisconnect}>
              {t('Disconnect')}
            </Button>
          )
        }
        headerAction={
          agent.canSignIn && (
            <IconButton
              size="sm"
              icon="plus"
              disabled={disabled}
              // The agent keeps one account: its own sign-in, run again, puts another in this one's place.
              label={t('Sign in with another account')}
              data-tooltip={t('Sign in with another account. It replaces this one: {{name}} keeps one account.', name)}
              onClick={onSignIn}
            />
          )
        }
      />
      <ErrorNotice summary={acpFaultLine(agent)} />
    </div>
  );
}

/** The question before the agent's members `leaving` are signed out, each by itself; the row follows the state the core
 *  then reports. Only a CLI that shares its sign-in with its own command outside Mixdog signs that command out too. */
export function acpDisconnectQuestion(
  agent: AcpAgentStatus,
  leaving: AcpAgentStatus[],
  run: PanelContext['run']
): SettingsConfirmation {
  const name = { name: agent.label };
  const external = leaving.find((member) => member.sharesExternalSignIn);
  return {
    title: t('Disconnect account?'),
    description: external
      ? t(
          'Every {{name}} session running in Mixdog ends now. The {{command}} command outside Mixdog uses the same sign-in, so it is signed out too.',
          { ...name, command: external.command }
        )
      : t('Every {{name}} session running in Mixdog ends now.', name),
    confirmLabel: t('Disconnect'),
    danger: true,
    onConfirm: async () => {
      for (const member of leaving) {
        await run('forgetProviderAuth', [member.provider], `acp-sign-out-${member.id}`);
      }
    },
  };
}

/** The agent's one sign-in and the dialog it waits in. `onClosed` is told when it was closed before its last step was
 *  done. */
export function useAcpSignIn(group: AcpAgentGroup, run: PanelContext['run'], onClosed?: () => void) {
  const { agent, members } = group;
  // The one sign-in's steps (the members it walks, in the core's order) and the step under way.
  const [steps, setSteps] = useState<AcpAgentStatus[]>([]);
  const [step, setStep] = useState(0);
  // Why the last sign-in ended at a step it did not finish, said beside that step until a sign-in starts again.
  const [signInFault, setSignInFault] = useState<{ id: string; text: string } | null>(null);
  // The dialog closed while its step settles: the sign-in goes on without it until that step ends.
  const [hidden, setHidden] = useState(false);
  // Another dialog is open: what the hidden sign-in has to show next, its failure or its next step, waits under it.
  const covered = useSyncExternalStore(subscribeModals, () => topNestedDialog() !== null);
  const [nextDue, setNextDue] = useState(false);
  // Counts sign-ins, so a step's flow the core starts after its sign-in was closed is cancelled rather than shown.
  const walk = useRef(0);
  const gone = useRef(false);
  useEffect(() => {
    gone.current = false;
    return () => {
      gone.current = true;
      walk.current += 1;
    };
  }, []);
  const login = useOAuthLoginFlow({
    run,
    keyId: `acp-${agent.id}`,
    cancelCapability: 'cancelOAuthProviderLogin',
    statusCapability: 'getOAuthProviderLoginStatus',
    statusError: t('Sign-in status could not be checked.'),
    // The core opens no browser for this sign-in: this window opens its page below.
    remote: false,
    // A finished sign-in has the core look at the agent again; the row follows its report, and the account's usage
    // is read again without holding the dialog for it.
    refresh: async () => {
      void refreshUsageDashboardAfterAuth(
        window.mixdogDesktop,
        members.map((member) => member.provider)
      );
      return undefined;
    },
    // A completed step hands over to the next in the same dialog; the last one closes it, the row then showing the
    // signed-in account.
    onDone: () => {
      if (gone.current) return;
      const next = step + 1;
      if (next >= steps.length) {
        endSignIn();
        return;
      }
      setStep(next);
      if (hidden) setNextDue(true);
      else begin(steps[next], walk.current);
    },
  });
  function begin(member: AcpAgentStatus, sign: number) {
    void login.start(async () => {
      const started = await run<RecordValue>(
        'beginOAuthProviderLogin',
        [member.provider],
        `acp-sign-in-${member.id}`,
        false,
        false,
        'throw'
      );
      if (walk.current === sign) return started;
      const startedId = String(record(started).flowId || '');
      if (startedId) void run('cancelOAuthProviderLogin', [startedId], `oauth-cancel-acp-${agent.id}`, false);
      return null;
    });
  }
  const { flow } = login;
  const flowId = String(flow?.flowId || '');
  const flowState = String(flow?.state || '');
  const page = String(flow?.url || flow?.manualUrl || '');
  const opened = useRef('');
  const current = steps[step];
  // A core that opens the browser itself does so on its own machine: a window on another one still opens the page.
  const opensItself = current?.loginOpensBrowser === true && !isRemoteHostRenderer();
  useEffect(() => {
    if (opensItself || !flowId || flowState !== 'pending' || !page || opened.current === flowId) return;
    opened.current = flowId;
    openExternalUrl(page);
  }, [opensItself, flowId, flowState, page]);
  // Between two steps no flow is open yet: the dialog waits on the next one.
  let dialogFlow = flow;
  if (!dialogFlow && steps.length) dialogFlow = { state: login.error ? 'failed' : 'pending' };
  const signingIn = Boolean(current) && String(dialogFlow?.state || '') === 'pending';
  // The sign-in itself is done and the core reads what the account runs: nothing is left to do in the browser.
  const settling = signingIn && dialogFlow?.settling === true;
  // The step's end brings the dialog back: its failure, or the next step.
  useEffect(() => {
    if (!settling && !covered) setHidden(false);
  }, [settling, covered]);
  useEffect(() => {
    if (!nextDue || hidden) return;
    setNextDue(false);
    begin(steps[step], walk.current);
  });
  const waitLabels = {
    startingLabel: t('Starting the agent and waiting for the sign-in page…'),
    waitingLabel: t('Finish signing in in your browser.'),
    settlingLabel: t('Signed in. Reading the models…'),
  };
  // One Sign in walks each member that is signed out as a step of one dialog, in the core's order (the official
  // server's browser consent, then the CLI's login); a member's own row or card walks that member alone.
  const signIn = (walked = members.filter((member) => member.canSignIn && member.state === agent.state)) => {
    if (!walked.length) return;
    walk.current += 1;
    setSignInFault(null);
    setSteps(walked);
    setStep(0);
    begin(walked[0], walk.current);
  };
  function endSignIn() {
    walk.current += 1;
    setSteps([]);
    setStep(0);
    login.close();
  }
  // Closed, cancelled or failed, the sign-in ends at its step, which says why: the steps already completed stay signed
  // in, and the steps after it are not begun. Closed while it settles, the step is signed in and the core reads its
  // models: only the dialog goes, and the walk goes on to the next step once the reading ends.
  function closeSignIn() {
    onClosed?.();
    if (settling) {
      setHidden(true);
      return;
    }
    const ending = signInEnding(flow, screenNoticeText(login.error));
    if (current && ending) setSignInFault({ id: current.id, text: ending });
    endSignIn();
  }
  useEffect(() => {
    if (group.connected) setSignInFault(null);
  }, [group.connected]);
  return {
    signIn,
    signingIn,
    covered,
    waitText: oauthWaitText(dialogFlow, waitLabels, login.pasted),
    /** Why the last sign-in ended short, while the row tells the step it ended at. */
    stepFault: signInFault?.id === group.telling.id ? signInFault.text : '',
    dialog: dialogFlow && !hidden && (
      <OAuthLoginDialog
        closeLabel={t('Close sign-in')}
        flow={dialogFlow}
        error={login.error}
        pasted={login.pasted}
        {...waitLabels}
        showFailureReason
        step={
          current && {
            title: signInStepTitle(current),
            // A single sign-in is no numbered step.
            position:
              steps.length > 1 ? t('Step {{step}} of {{count}}', { step: step + 1, count: steps.length }) : undefined,
          }
        }
        paste={
          flow?.manualCodeSupported === true
            ? {
                // A page that sends the browser back to the agent shows no code: its last address is pasted.
                ...(current?.loginTakesRedirect
                  ? {
                      title: t('Sign-in redirect URL or code'),
                      placeholder: t('Paste the final redirect URL or code'),
                    }
                  : {
                      title: t('Code from the sign-in page'),
                      placeholder: t('Paste the code'),
                    }),
                error: login.pasteError,
                onSubmit: (code, form) => {
                  form.reset();
                  login.setPasteError('');
                  if (code.trim()) login.markPasted();
                  void run<RecordValue>(
                    'completeOAuthProviderLogin',
                    [flowId, code],
                    `acp-sign-in-code-${agent.id}`,
                    false,
                    false,
                    'throw'
                  )
                    .then((next) => {
                      if (next) login.mergeFlow(record(next));
                    })
                    .catch((reason) => {
                      if (form.isConnected) login.setPasteError(pasteErrorNotice(reason));
                    });
                },
              }
            : undefined
        }
        disabled={false}
        onClose={closeSignIn}
      />
    ),
  };
}

function AcpAgentRow({
  group,
  busy,
  installRequested,
  onInstall,
  signInAfterInstall,
  onSignInAfterInstall,
  onSigningIn,
  onCheckAgain,
  checkBlocked,
  run,
  confirm,
}: {
  group: AcpAgentGroup;
  busy: boolean;
  /** The app's install request is still open. */
  installRequested: boolean;
  onInstall(): void;
  /** An install just ended well: the sign-in it leaves to do opens by itself. */
  signInAfterInstall: boolean;
  /** Told once the row has acted on `signInAfterInstall`. */
  onSignInAfterInstall(): void;
  /** Told when the agent's sign-in starts or stops waiting. */
  onSigningIn(id: string, pending: boolean): void;
  /** Has the core look at every agent again; `checkBlocked` while that would cut into work under way. */
  onCheckAgain(): void;
  checkBlocked: boolean;
  run: PanelContext['run'];
  confirm: PanelContext['confirm'];
}) {
  const { agent, members } = group;
  const { signIn, signingIn, waitText, stepFault, dialog } = useAcpSignIn(group, run);
  useEffect(() => {
    onSigningIn(agent.id, signingIn);
    return () => onSigningIn(agent.id, false);
  }, [agent.id, signingIn, onSigningIn]);
  const words = signingIn
    ? { status: t('Signing in…'), tone: 'muted' as const, description: waitText }
    : acpAgentWords(agent);
  // Short of connected, the row names the step it tells: the steps after it wait on it.
  const stepWords =
    group.usable.length > 1 && !group.connected && !signingIn && ACP_CONNECT_STEPS[group.telling.provider];
  const description = stepWords ? stepWords(words.description) : words.description;
  const fault = stepFault || acpFaultLine(agent);
  const blocked = busy || installRequested || acpAgentRunning(agent);
  // Right after an install, a sign-in it leaves to do opens by itself; any other state it ends in only ends the wait.
  // biome-ignore lint/correctness/useExhaustiveDependencies: it acts when the install's end meets the state the core settles on.
  useEffect(() => {
    if (!signInAfterInstall || acpAgentRunning(agent)) return;
    onSignInAfterInstall();
    if (agent.state === 'signedOut' && agent.canSignIn) signIn();
  }, [signInAfterInstall, agent.state, agent.canSignIn]);
  const disconnect = (leaving: AcpAgentStatus[]) => confirm(acpDisconnectQuestion(agent, leaving, run));
  // Only the official server (Gemini) has a platform it does not run on; the CLI's models stay.
  const geminiUnavailable = agent.state !== 'unsupported' && members.some((member) => member.state === 'unsupported');
  // A step Mixdog holds at one version is never offered the registry's newer one: whatever its state, the row says it
  // is held and why, and names a newer install it kept.
  const held = members.find((member) => member.heldAt);
  // What a row in `shown`'s state offers: the progress of its install or update, else its install, update, sign-in
  // or check-again action, alongside Disconnect whenever any usable member is signed in (or Disconnect alone on a
  // refused account).
  const controlOf = (shown: AcpAgentStatus, rowSigningIn: boolean, connect: () => void, leave: () => void) => {
    const own = { name: shown.label };
    if (shown.state === 'installing' || shown.state === 'updating') {
      return (
        <SlotProgress
          percent={null}
          label={shown.state === 'installing' ? t('Installing {{name}}…', own) : t('Updating {{name}}…', own)}
        />
      );
    }
    if (rowSigningIn || acpAgentRunning(shown) || shown.state === 'unsupported') return null;
    const leaveAction = shown.canSignOut ? (
      <Button variant="quiet-danger" size="sm" disabled={blocked} onClick={leave}>
        {t('Disconnect')}
      </Button>
    ) : null;
    // Refused by the agent, the account is still signed in: leaving it is the way to another.
    if (shown.state === 'failed' && group.telling.canSignOut && leaveAction) return leaveAction;
    let primary: ReactNode;
    if (shown.canInstall && shown.state === 'notInstalled') {
      primary = (
        <Button size="sm" disabled={blocked} aria-label={t('Install {{name}}', own)} onClick={onInstall}>
          {shown.lastError?.action === 'install' ? t('Retry') : t('Install')}
        </Button>
      );
    } else if (shown.canInstall && (shown.state === 'versionTooOld' || shown.state === 'versionUnknown')) {
      primary = (
        <Button size="sm" disabled={blocked} aria-label={t('Update {{name}}', own)} onClick={onInstall}>
          {shown.lastError?.action === 'update' ? t('Retry') : t('Update')}
        </Button>
      );
    } else if (shown.canSignIn && shown.state === 'signedOut') {
      primary = (
        <Button size="sm" disabled={blocked} aria-label={t('Connect {{name}}', own)} onClick={connect}>
          {stepFault ? t('Retry') : t('Connect')}
        </Button>
      );
    } else {
      // A row with no action of its own goes on by the core looking again, as its words say; a failed check is retried so.
      primary = (
        <Button size="sm" disabled={checkBlocked} onClick={onCheckAgain}>
          {shown.state === 'failed' ? t('Retry') : t('Check again')}
        </Button>
      );
    }
    return leaveAction ? (
      <>
        {primary}
        {leaveAction}
      </>
    ) : (
      primary
    );
  };
  // Antigravity counts as connected only when every usable member is signed in and the first reports its models; short
  // of that the group stays as one row guiding the user through the first step not done.
  const usageProviders = [...group.usable].reverse().map((member) => member.provider);
  return (
    <>
      {group.connected ? (
        <div data-acp-agent={agent.id} data-acp-state={signingIn ? 'signingIn' : 'ready'}>
          <AgentAccountCard
            agent={agent}
            usageProviders={usageProviders}
            disabled={blocked || signingIn}
            onRefresh={() => {
              if (!checkBlocked) onCheckAgain();
            }}
            onDisconnect={() => disconnect(group.usable.filter((member) => member.canSignOut))}
            onSignIn={() => signIn(group.usable.filter((member) => member.canSignIn))}
          />
        </div>
      ) : (
        <ExtensionItemRow
          icon={<ProviderIcon provider={agent.provider} width={16} height={16} />}
          title={agent.label}
          status={words.status}
          tone={words.tone}
          description={description}
          fault={fault}
          dataAttributes={{ 'data-acp-agent': agent.id, 'data-acp-state': signingIn ? 'signingIn' : agent.state }}
          control={controlOf(
            agent,
            signingIn,
            () => signIn(),
            () => disconnect(group.usable.filter((member) => member.canSignOut))
          )}
        />
      )}
      {geminiUnavailable && (
        <ExtensionNote>
          {t('Gemini models do not run on this computer. Antigravity offers its Claude and GPT models here.')}
        </ExtensionNote>
      )}
      {held && (
        <ExtensionNote>
          {newerThan(held.version, held.heldAt)
            ? t(
                'Gemini models are held at version {{held}}; the newer version {{version}} installed here is kept. The public registry now distributes a different program for this agent, so Mixdog installs the last compatible server.',
                { held: held.heldAt, version: held.version }
              )
            : t(
                'Gemini models are held at version {{held}}: the public registry now distributes a different program for this agent, so Mixdog installs the last compatible server.',
                { held: held.heldAt }
              )}
        </ExtensionNote>
      )}
      {dialog}
    </>
  );
}

/** The install or update: the core fetches every agent's programs and answers at the end, its progress showing as each
 *  agent's state. It is sent outside the queued commands of `run`, so switching Antigravity ACP off (which ends the
 *  install) is not held behind it. `onEnded` is told whether it ended well. */
export function useAcpInstall(api: PanelContext['api'], enabled: boolean, onEnded: (installed: boolean) => void) {
  const [install, setInstall] = useState({ running: false, error: '' });
  const on = useRef(false);
  on.current = enabled;
  // A failure belongs to the agents it was about: switching them off ends them, and the failure with them.
  useEffect(() => {
    if (!enabled) setInstall((current) => (current.error ? { ...current, error: '' } : current));
  }, [enabled]);
  const onInstall = () => {
    if (install.running || !api.invokeCapability) return;
    setInstall({ running: true, error: '' });
    void Promise.resolve(
      api.invokeCapability<RecordValue>({ capability: 'installBuiltinFeature', args: ['acpAgents'] })
    ).then(
      () => {
        invalidateCapabilitySettings(api, 'installBuiltinFeature');
        setInstall({ running: false, error: '' });
        onEnded(on.current);
      },
      // An install ended by switching Antigravity ACP off is no failure to report.
      (error: unknown) => {
        setInstall({ running: false, error: on.current ? reason(error) : '' });
        onEnded(false);
      }
    );
  };
  return { install, onInstall };
}

/** Antigravity ACP among the providers: its switch, off until the user turns it on, and once on each agent the core
 *  reports, its presets as one, with its state, its install, update and sign-in, and a way to look again. */
export function AcpProviders({
  api,
  data,
  pending,
  run,
  confirm,
}: Pick<PanelContext, 'api' | 'data' | 'pending' | 'run' | 'confirm'>) {
  // The live value over the settings read, as every reader of `toolModules` takes it.
  const live = useSection<RecordValue>('toolModules');
  const value = { ...record(data.toolModules), ...record(live) }.acpAgents;
  const enabled = record(value).enabled === true;
  const busy = Boolean(pending);
  // An install that ended well hands the row the sign-in it leaves to do.
  const [signInNext, setSignInNext] = useState(false);
  const { install, onInstall } = useAcpInstall(api, enabled, setSignInNext);
  useEffect(() => {
    if (!enabled) setSignInNext(false);
  }, [enabled]);
  const groups = acpAgentGroups(value);
  // With no agent reported there is no row to carry Check again; once connected, the account card carries
  // the single refresh button so the section header does not duplicate it.
  const refreshShown = !groups.length;
  const checking = acpAgentsOf(value).some(acpAgentRunning);
  // The core's answer to a failed install is the failure an agent's row or card already says.
  const said = groups.some(({ agent }) => Boolean(agent.lastError));
  // A look again would bring a CLI up to date under its own running sign-in.
  const [signingIn, setSigningIn] = useState<ReadonlySet<string>>(() => new Set());
  const noteSignIn = useCallback(
    (id: string, pending: boolean) =>
      setSigningIn((current) => {
        if (current.has(id) === pending) return current;
        const next = new Set(current);
        if (pending) next.add(id);
        else next.delete(id);
        return next;
      }),
    []
  );
  const checkBlocked = busy || install.running || checking || signingIn.size > 0;
  const canCheckAgain = useRef(false);
  canCheckAgain.current = enabled && !checkBlocked;
  // Asking for the agents while they are on has the core look at every agent's programs again.
  const onCheckAgain = () => {
    if (!canCheckAgain.current) return;
    void run('setBuiltinToolEnabled', ['acpAgents', true], 'acp-check-again');
  };
  // A host with no ACP agents reports none.
  if (value === undefined) return null;
  return (
    <section className="settings-group settings-provider-cards" data-acp-agents="true">
      <header>
        <div className="settings-group-head">
          <h3>{t('Antigravity ACP')}</h3>
          <div className="settings-acp-head-actions">
            {enabled && refreshShown && (
              <IconButton
                icon={<RefreshCw size={16} aria-hidden="true" />}
                label={t('Check again')}
                disabled={checkBlocked}
                onClick={onCheckAgain}
              />
            )}
            {/* Switching off ends an install under way, so the switch is not held behind it. */}
            <Switch
              label={t('Antigravity ACP')}
              checked={enabled}
              disabled={busy}
              optimistic={false}
              onChange={(next) => void run('setBuiltinToolEnabled', ['acpAgents', next], 'acp-switch')}
            />
          </div>
        </div>
      </header>
      {enabled &&
        (groups.length ? (
          groups.map((group) => (
            <div className="settings-group-body" key={group.agent.id}>
              <AcpAgentRow
                group={group}
                busy={busy}
                installRequested={install.running}
                onInstall={onInstall}
                signInAfterInstall={signInNext}
                onSignInAfterInstall={() => setSignInNext(false)}
                onSigningIn={noteSignIn}
                onCheckAgain={onCheckAgain}
                checkBlocked={checkBlocked}
                run={run}
                confirm={confirm}
              />
            </div>
          ))
        ) : (
          <div className="settings-group-body">
            <ListEmpty text={t('No agents were reported. Check again, or update Mixdog if none appear.')} />
          </div>
        ))}
      {enabled && !said && install.error && (
        <ErrorNotice summary={t('Install failed: {{message}}', { message: install.error })} />
      )}
    </section>
  );
}
