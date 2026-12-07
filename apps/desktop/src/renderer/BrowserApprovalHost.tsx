import { Globe } from 'lucide-react';
import { useEffect, useState, useSyncExternalStore } from 'react';
import { approvalAllowIsPointerOnly } from '../shared/approval-enter-rule';
import { loginSiteLabel } from '../shared/login-site';
import { actionLabel, actionQuestion, alwaysAllowScope } from './ApprovalCard';
import {
  type ApprovalButton,
  ApprovalPageSnapshot,
  ApprovalPreviewRow,
  ApprovalPrompt,
  addressOf,
  parseApprovalPageSnapshot,
  safeApprovalImageUrl,
} from './approval-prompt';
import {
  subscribeBrowserApprovals,
  type BrowserApprovalAnswer,
  type BrowserApprovalPrompt,
  type BrowserApprovalStepSummary,
} from './browser-approval-protocol';
export type { BrowserApprovalPrompt, BrowserApprovalStepSummary } from './browser-approval-protocol';
import { pcCoreClient } from './core-direct/client';
import { setBrowserApprovalSessionIds, setHostBrowserApprovalSessionIds } from './browser-approval-marks';
import { showDesktopToast } from './desktop-toasts';
import { t } from './i18n';
import { PixelIcon } from './pixel-icon';

/** The store action a kind of gated step is mapped to for its card title. */
const KIND_ACTION: Record<string, string> = {
  submit: 'browser_submit',
  post: 'browser_post',
  upload: 'browser_upload',
};

const MORE_STEPS_LINE = /^… and (\d+) more$/;
const MAX_LOW_RISK_STEPS = 4;

const FALLBACK_KEYS: Record<string, string> = {
  field: 'field',
  button: 'button',
  link: 'link',
  checkbox: 'checkbox',
  radio: 'radio button',
  'radio button': 'radio button',
  switch: 'switch',
  tab: 'tab',
  menuItem: 'menu item',
  'menu item': 'menu item',
  option: 'option',
  select: 'dropdown',
  dropdown: 'dropdown',
};

function fallbackLabel(kind?: string): string {
  return kind && kind in FALLBACK_KEYS ? t(FALLBACK_KEYS[kind]) : '';
}

/** Localizes one structured step summary in the active UI language. */
function formatApprovalStep(step: BrowserApprovalStepSummary, options?: { hasMarkedSpot?: boolean }): string {
  const generic = fallbackLabel(step.fallback);
  const label = step.label || generic;
  const hasValue = typeof step.value === 'string';
  const value = step.value ?? '';
  switch (step.verb) {
    case 'fill': {
      const fieldLabel = label || t('field');
      if (hasValue) {
        return step.submit
          ? t('Fill {{label}} = "{{value}}" and submit', { label: fieldLabel, value })
          : t('Fill {{label}} = "{{value}}"', { label: fieldLabel, value });
      }
      return step.submit
        ? t('Fill {{label}} and submit', { label: fieldLabel })
        : t('Fill {{label}}', { label: fieldLabel });
    }
    case 'select': {
      const fieldLabel = label || t('field');
      if (hasValue) {
        return step.submit
          ? t('Choose {{label}} = "{{value}}" and submit', { label: fieldLabel, value })
          : t('Choose {{label}} = "{{value}}"', { label: fieldLabel, value });
      }
      return step.submit
        ? t('Choose {{label}} and submit', { label: fieldLabel })
        : t('Choose {{label}}', { label: fieldLabel });
    }
    case 'click':
      if (step.label) {
        return step.submit
          ? t('Click "{{label}}" and submit', { label: step.label })
          : t('Click "{{label}}"', { label: step.label });
      }
      if (generic) {
        return step.submit
          ? t('Click {{label}} and submit', { label: generic })
          : t('Click {{label}}', { label: generic });
      }
      if (options?.hasMarkedSpot) {
        return step.submit ? t('Click the marked spot and submit') : t('Click the marked spot');
      }
      return step.submit ? t('Click and submit') : t('Click');
    case 'press':
      return step.key ? t('Press {{key}}', { key: step.key }) : t('Press key');
    case 'upload':
      return step.label ? t('Upload files to {{label}}', { label: step.label }) : t('Upload files');
    case 'hover':
      return label ? t('Hover {{label}}', { label }) : t('Hover');
    case 'scroll':
      return t('Scroll page');
    case 'read':
      return t('Read page');
    case 'navigate':
      return t('Navigate');
    default: {
      const base = t('Browser action');
      return step.submit ? t('{{step}} and submit', { step: base }) : base;
    }
  }
}

/** Index of the one step whose bounding box is drawn on the snapshot, or -1 when
 *  there is no target box (or a multi-step list did not identify which step is marked). */
function markedStepIndex(steps: BrowserApprovalStepSummary[], hasMarkedSpot: boolean): number {
  if (!hasMarkedSpot || !steps.length) return -1;
  const explicit = steps.findIndex((step) => step.marked === true);
  if (explicit !== -1) return explicit;
  return steps.length === 1 ? 0 : -1;
}

function localizeTargetText(raw: string): string {
  if (!raw || raw === 'control') return '';
  if (raw in FALLBACK_KEYS) return t(FALLBACK_KEYS[raw]);
  return raw
    .split('\n')
    .map((line) => {
      const match = MORE_STEPS_LINE.exec(line);
      return match ? t('and {{n}} more', { n: Number(match[1]) }) : line;
    })
    .join('\n');
}

function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** What "Always allow" would change, in the card's own words. */
export function alwaysAllowNote(requester: string, kinds: readonly string[]): string {
  return alwaysAllowScope(requester, kinds.map((kind) => actionLabel(KIND_ACTION[kind] ?? kind)).join(', '));
}

// The waiting browser approvals, oldest first, and which chats dock them: a
// conversation showing a prompt's top-level chat claims it and docks it. An
// unclaimed one stays queued and marks its session in the session list.
let queue: BrowserApprovalPrompt[] = [];
const claims = new Map<string, number>();
const listeners = new Set<() => void>();
let version = 0;
const notify = () => {
  version += 1;
  setBrowserApprovalSessionIds(queue.flatMap((prompt) => [surfaceOf(prompt), prompt.sessionId]));
  for (const listener of listeners) listener();
};
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};
const surfaceOf = (prompt: BrowserApprovalPrompt) => prompt.surfaceSessionId || prompt.sessionId;
const drop = (id: string) => {
  const next = queue.filter((entry) => entry.id !== id);
  if (next.length === queue.length) return;
  queue = next;
  notify();
};

function useStoreVersion(): number {
  return useSyncExternalStore(
    subscribe,
    () => version,
    () => version
  );
}

/** The browser approvals docked in `sessionId`'s chat (claimed while mounted). */
export function useBrowserApprovals(sessionId: string): BrowserApprovalPrompt[] {
  useStoreVersion();
  useEffect(() => {
    if (!sessionId) return;
    claims.set(sessionId, (claims.get(sessionId) ?? 0) + 1);
    notify();
    return () => {
      const left = (claims.get(sessionId) ?? 1) - 1;
      if (left > 0) claims.set(sessionId, left);
      else claims.delete(sessionId);
      notify();
    };
  }, [sessionId]);
  return sessionId ? queue.filter((prompt) => surfaceOf(prompt) === sessionId || prompt.sessionId === sessionId) : [];
}

// How a card the core raised is answered, by prompt id; a card without an entry came over the IPC channel.
const protocolAnswers = new Map<string, BrowserApprovalAnswer>();

function answer(prompt: BrowserApprovalPrompt, decision: 'once' | 'session' | 'always' | 'deny', reason = '') {
  const viaCore = protocolAnswers.get(prompt.id);
  if (viaCore) {
    if (viaCore(decision, reason || undefined)) {
      protocolAnswers.delete(prompt.id);
      drop(prompt.id);
    }
    return;
  }
  drop(prompt.id);
  void window.mixdogDesktop?.browserApprovalDecide?.(prompt.id, decision, reason || undefined);
}

/** One step as a row: a filled field as its label and value, any other step
 *  (a submit among them) as its sentence. */
function stepRow(step: BrowserApprovalStepSummary, hasMarkedSpot: boolean): { label?: string; text: string } {
  const field = step.verb === 'fill' || step.verb === 'select';
  if (field && !step.submit && step.label && typeof step.value === 'string') {
    return { label: step.label, text: step.value };
  }
  return { text: formatApprovalStep(step, { hasMarkedSpot }) };
}

/** The steps as rows, low-risk ones capped with `and {{n}} more` (formatApprovalSteps' rule). */
function StepRows({ steps, hasMarkedSpot }: { steps: BrowserApprovalStepSummary[]; hasMarkedSpot: boolean }) {
  const markedIdx = markedStepIndex(steps, hasMarkedSpot);
  let lowRiskShown = 0;
  let hidden = 0;
  const shown: Array<{ step: BrowserApprovalStepSummary; index: number }> = [];
  for (let index = 0; index < steps.length; index++) {
    const step = steps[index];
    if (step.lowRisk) {
      if (lowRiskShown >= MAX_LOW_RISK_STEPS) {
        hidden += 1;
        continue;
      }
      lowRiskShown += 1;
    }
    shown.push({ step, index });
  }
  return (
    <dl className="approval-fields">
      {shown.map(({ step, index }) => {
        const row = stepRow(step, index === markedIdx);
        return (
          <div key={index} data-sentence={row.label ? undefined : ''}>
            {row.label && <dt title={row.label}>{row.label}</dt>}
            <dd title={row.text}>{row.text}</dd>
          </div>
        );
      })}
      {hidden > 0 && (
        <div data-sentence="">
          <dd>{t('and {{n}} more', { n: hidden })}</dd>
        </div>
      )}
    </dl>
  );
}

/** The rows: where it sends (an upload's receiver, a cross-site form's
 *  target), what it does (the steps) and the files it touches. */
function BrowserApprovalRows({ prompt, hasMarkedSpot }: { prompt: BrowserApprovalPrompt; hasMarkedSpot: boolean }) {
  const files = prompt.files ?? [];
  const page = prompt.origin || prompt.url;
  const site = loginSiteLabel(prompt.url);
  const receiverSite = prompt.receiverOrigin ? loginSiteLabel(prompt.receiverOrigin) : '';
  const showCrossSiteReceiver = files.length === 0 && Boolean(receiverSite) && receiverSite !== site;
  return (
    <>
      {showCrossSiteReceiver && (
        <ApprovalPreviewRow
          icon={<PixelIcon name="globe" />}
          main={<span title={prompt.receiverOrigin}>{t('Sends to {{site}}', { site: receiverSite })}</span>}
        />
      )}
      {files.length > 0 && (
        <ApprovalPreviewRow
          icon={<PixelIcon name={prompt.receiverOrigin ? 'globe' : 'alert'} />}
          warn={!prompt.receiverOrigin}
          main={prompt.receiverOrigin || t('Receiving site not confirmed')}
          sub={
            prompt.receiverOrigin
              ? prompt.receiverOrigin !== prompt.origin
                ? t('Frame embedded in {{origin}}', { origin: page })
                : t('Upload to')
              : t('Page: {{origin}}', { origin: page })
          }
        />
      )}
      {prompt.formFields?.length ? (
        <dl className="approval-fields" data-form-fields="">
          {prompt.formFields.map((field, index) => {
            const label = field.label || t('field');
            return (
              // biome-ignore lint/suspicious/noArrayIndexKey: form fields are positional in DOM order
              <div key={index}>
                <dt title={label}>{label}</dt>
                <dd title={field.value}>{field.value}</dd>
              </div>
            );
          })}
        </dl>
      ) : null}
      {prompt.steps?.length ? (
        <StepRows steps={prompt.steps} hasMarkedSpot={hasMarkedSpot} />
      ) : (
        localizeTargetText(prompt.target) && <p className="approval-text">{localizeTargetText(prompt.target)}</p>
      )}
      {files.length > 0 ? (
        <ul className="approval-files">
          {files.map((file) => {
            const thumb = safeApprovalImageUrl(file.thumbnail);
            return (
              <li key={file.path} className="approval-file-row" data-warn={file.outside || undefined}>
                {thumb ? (
                  <img className="approval-file-thumb" src={thumb} alt="" />
                ) : (
                  <PixelIcon name={file.outside ? 'alert' : 'file'} />
                )}
                <span className="approval-file" title={file.path}>
                  {file.name}
                </span>
                {file.outside && <span className="approval-tag">{t('Outside the project')}</span>}
                <span className="approval-file-meta" title={file.path}>
                  {fileSize(file.size)} · {file.path}
                </span>
              </li>
            );
          })}
        </ul>
      ) : (
        prompt.paths.map((path) => <ApprovalPreviewRow key={path} icon={<PixelIcon name="file" />} main={path} />)
      )}
    </>
  );
}

/** A Browser Use submit, post or upload as the approval card: allow once,
 *  allow for this conversation on this site, always allow on this site
 *  (this bot, registrable origin; undone in the bot's profile), or deny.
 *  Operator-confirmed actions and real payments only ever ask once. */
export function BrowserApprovalCard({
  prompt,
  queueLabel,
  hostSessionId = '',
}: {
  prompt: BrowserApprovalPrompt;
  queueLabel?: string;
  hostSessionId?: string;
}) {
  const requester = prompt.requester || prompt.sessionId;
  const files = prompt.files ?? [];
  const grantSite = loginSiteLabel(prompt.url);
  const certainPayment = prompt.payment === true;
  // Certain payments, unconfirmed upload receivers, and files outside the project take a click; Enter never allows.
  const paymentClickOnly = approvalAllowIsPointerOnly(prompt);
  const uploadRisky = (files.length > 0 && !prompt.receiverOrigin) || files.some((file) => file.outside);
  const pointerOnly = paymentClickOnly || uploadRisky;
  const kind = prompt.remember?.kinds[0];
  let title = t('Allow this action?');
  if (certainPayment) title = actionQuestion('payment');
  else if (files.length) title = actionQuestion('browser_upload');
  else if (kind && KIND_ACTION[kind]) title = actionQuestion(KIND_ACTION[kind]);
  else if (prompt.action === 'fill' || prompt.action === 'sequence' || prompt.action === 'press')
    title = actionQuestion('browser_submit');
  // The tooltips: what "Always allow" changes, and why an allow takes a click.
  const riskNote = uploadRisky
    ? t('This is not confirmed, so allowing takes a click; Enter does not allow.')
    : paymentClickOnly
      ? t('Allowing takes a click; Enter does not allow.')
      : '';
  const scope = prompt.remember ? alwaysAllowNote(requester, prompt.remember.kinds) : '';
  // 거부 · 항상 허용 · 이번만 허용, always all three; a request that cannot be remembered keeps 항상 허용 disabled.
  const buttons: ApprovalButton[] = [
    { label: t('Approval: Deny'), deny: true },
    {
      label: t('Always allow'),
      always: true,
      disabled: !prompt.remember,
      hint: prompt.remember
        ? [scope, riskNote].filter(Boolean).join(' ')
        : certainPayment
          ? t('A payment is asked every time.')
          : t('This action is asked every time.'),
      onClick: () => answer(prompt, 'always'),
    },
    {
      label: t('Allow just once'),
      tone: 'primary' as const,
      hint: riskNote || undefined,
      onClick: () => answer(prompt, 'once'),
    },
  ];
  const surface = surfaceOf(prompt);
  const favicon = safeApprovalImageUrl(prompt.favicon);
  const snapshot = parseApprovalPageSnapshot(prompt.snapshot);
  const hasMarkedSpot = Boolean(snapshot?.targetBox);
  const headTitle = (prompt.pageTitle && prompt.pageTitle.trim()) || grantSite || t('Browser');
  return (
    <ApprovalPrompt
      title={title}
      requester={requester}
      sessionLink={
        prompt.sessionId && prompt.sessionId !== surface && prompt.sessionId !== hostSessionId
          ? { sessionId: prompt.sessionId, label: t('Open session') }
          : null
      }
      queue={queueLabel}
      head={{
        favicon,
        icon: <Globe />,
        title: headTitle,
        address: addressOf(prompt.url),
        pinAddress: Boolean(prompt.url),
      }}
      visual={snapshot ? <ApprovalPageSnapshot snapshot={snapshot} label={headTitle} /> : undefined}
      preview={<BrowserApprovalRows prompt={prompt} hasMarkedSpot={hasMarkedSpot} />}
      more={prompt.details ? <pre className="approval-detail">{prompt.details}</pre> : undefined}
      buttons={buttons}
      focus={pointerOnly ? 'deny' : 'primary'}
      enterAllows={!pointerOnly}
      onDeny={(reason) => answer(prompt, 'deny', reason)}
      kind="browser"
    />
  );
}

/** Receives the browser approvals for this window: keeps the queue (each one
 *  leaves when answered, closed or expired), tells a failed "always allow"
 *  save. It renders nothing: a prompt docks in its own chat when that chat is
 *  open, and otherwise only marks its session (see browser-approval-marks). */
export function BrowserApprovalHost({
  client: given,
}: {
  client?: Parameters<typeof subscribeBrowserApprovals>[0] | null;
} = {}) {
  // The PC core's client as it is now: a reopen replaces it, and the connection says so (a status change, or the replaced store
  // committing), so the cards are followed on the client that is open and not on the one the first render read.
  const [current, setCurrent] = useState(() => pcCoreClient());
  useEffect(() => {
    const refresh = () => setCurrent(pcCoreClient());
    refresh();
    return window.mixdogDesktop?.sections?.subscribe((push) => {
      if (push.kind === 'status' || (push.kind === 'replace' && push.stage === 'commit')) refresh();
    });
  }, []);
  const client = given === undefined ? current : given;
  // The core's own cards: each leaves when answered or when the core resolved it elsewhere.
  useEffect(() => {
    if (!client) return;
    return subscribeBrowserApprovals(
      client,
      (prompt, viaCore) => {
        protocolAnswers.set(prompt.id, viaCore);
        queue = [...queue.filter((entry) => entry.id !== prompt.id), prompt];
        notify();
      },
      (id) => {
        protocolAnswers.delete(id);
        drop(id);
      }
    );
  }, [client]);
  useEffect(
    () =>
      window.mixdogDesktop?.onBrowserApproval?.((prompt) => {
        if ('saveFailed' in prompt) {
          showDesktopToast(t('Allowed this once. The setting could not be saved.'), 'warn');
          return;
        }
        const rest = queue.filter((entry) => entry.id !== prompt.id);
        queue = prompt.closed ? rest : [...rest, prompt as BrowserApprovalPrompt];
        notify();
      }),
    []
  );
  // A paired device: host marks light up unsubscribed sessions in the drawer before their chat attaches.
  useEffect(() => {
    const stop = window.mixdogDesktop?.onBrowserApprovalSessions?.(setHostBrowserApprovalSessionIds);
    return () => {
      stop?.();
      setHostBrowserApprovalSessionIds([]);
    };
  }, []);
  return null;
}
