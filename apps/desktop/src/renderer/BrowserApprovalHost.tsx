import { Globe } from 'lucide-react';
import { useEffect, useState, useSyncExternalStore } from 'react';
import { approvalAllowIsPointerOnly } from '../shared/approval-enter-rule';
import { loginSiteLabel } from '../shared/login-site';
import { actionLabel, actionQuestion, alwaysAllowScope, ApprovalTextEditor, useHandoverPage } from './ApprovalCard';
import {
  type ApprovalButton,
  type ApprovalFact,
  ApprovalFacts,
  ApprovalOwnWords,
  ApprovalPageSnapshot,
  ApprovalPrompt,
  ApprovalRaw,
  ApprovalTarget,
  ApprovalTop,
  ApprovalWhere,
  ApprovalWords,
  addressOf,
  parseApprovalPageSnapshot,
  safeApprovalImageUrl,
  spelled,
} from './approval-prompt';
import {
  subscribeBrowserApprovals,
  type BrowserApprovalAnswer,
  type BrowserApprovalPrompt,
  type BrowserApprovalStepSummary,
} from './browser-approval-protocol';
export type { BrowserApprovalPrompt, BrowserApprovalStepSummary } from './browser-approval-protocol';
import { takeHandedOver, useHandedOver } from './conversation-handed-over';
import { useConversationReleaseHold } from './conversation-release';
import { pcCoreClient } from './core-direct/client';
import { setBrowserApprovalSessionIds, setHostBrowserApprovalSessionIds } from './browser-approval-marks';
import { showDesktopToast } from './desktop-toasts';
import type { ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { useOwnWords } from './own-words';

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

/** A control's name without the marks that keep a left-to-right part of it in order, as in Gmail's "Send (Ctrl-Enter)": a
 *  whole pair turns nothing. Any other mark stays, to be spelled out. */
const controlName = (name: string): string =>
  name.replace(
    /\u202a([^\u202a-\u202e\u2066-\u2069]*)\u202c|\u2066([^\u202a-\u202e\u2066-\u2069]*)\u2069/g,
    (_, embedded?: string, isolated?: string) => embedded ?? isolated ?? ''
  );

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

// The waiting browser approvals, oldest first: a conversation showing a prompt's top-level chat docks it. Each marks its
// session in the session list.
let queue: BrowserApprovalPrompt[] = [];
const listeners = new Set<() => void>();
const notify = () => {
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
const readQueue = () => queue;

/** The browser approvals docked in `sessionId`'s chat. */
export function useBrowserApprovals(sessionId: string): BrowserApprovalPrompt[] {
  const waiting = useSyncExternalStore(subscribe, readQueue, readQueue);
  return sessionId ? waiting.filter((prompt) => surfaceOf(prompt) === sessionId || prompt.sessionId === sessionId) : [];
}

// How a card the core raised is answered, by prompt id; a card without an entry came over the IPC channel.
const protocolAnswers = new Map<string, BrowserApprovalAnswer>();

function answer(
  prompt: BrowserApprovalPrompt,
  decision: 'once' | 'session' | 'always' | 'deny',
  reason = '',
  sendText?: string
) {
  const viaCore = protocolAnswers.get(prompt.id);
  if (viaCore) {
    if (viaCore(decision, reason || undefined, sendText)) {
      protocolAnswers.delete(prompt.id);
      drop(prompt.id);
    }
    return;
  }
  drop(prompt.id);
  void window.mixdogDesktop?.browserApprovalDecide?.(prompt.id, decision, reason || undefined, sendText);
}

/** One step as a fact: a filled field as its label and value, any other step
 *  (a submit among them) as its sentence. */
function stepFact(step: BrowserApprovalStepSummary, hasMarkedSpot: boolean): ApprovalFact {
  const field = step.verb === 'fill' || step.verb === 'select';
  if (field && !step.submit && step.label && typeof step.value === 'string') {
    return { label: step.label, value: step.value };
  }
  return { value: formatApprovalStep(step, { hasMarkedSpot }) };
}

/** The steps as facts, low-risk ones capped with `and {{n}} more`. */
function stepFacts(steps: BrowserApprovalStepSummary[], hasMarkedSpot: boolean): ApprovalFact[] {
  const markedIdx = markedStepIndex(steps, hasMarkedSpot);
  let lowRiskShown = 0;
  let hidden = 0;
  const facts: ApprovalFact[] = [];
  for (const [index, step] of steps.entries()) {
    if (step.lowRisk) {
      if (lowRiskShown >= MAX_LOW_RISK_STEPS) {
        hidden += 1;
        continue;
      }
      lowRiskShown += 1;
    }
    facts.push(stepFact(step, index === markedIdx));
  }
  return hidden > 0 ? [...facts, { value: t('and {{n}} more', { n: hidden }) }] : facts;
}

/** Where it sends: a cross-site form's receiver, or an upload's. */
function BrowserApprovalTarget({ prompt }: { prompt: BrowserApprovalPrompt }) {
  const page = prompt.origin || prompt.url;
  const receiver = prompt.receiverOrigin;
  if (!prompt.files?.length) {
    const site = receiver ? loginSiteLabel(receiver) : '';
    if (!site || site === loginSiteLabel(prompt.url)) return null;
    return <ApprovalTarget main={t('Sends to {{site}}', { site })} title={receiver} />;
  }
  if (!receiver) {
    return (
      <ApprovalTarget warn main={t('Receiving site not confirmed')} sub={t('Page: {{origin}}', { origin: page })} />
    );
  }
  const framed = receiver !== prompt.origin;
  return (
    <ApprovalTarget
      main={receiver}
      sub={framed ? t('Frame embedded in {{origin}}', { origin: page }) : t('Upload to')}
    />
  );
}

/** What it fills in and does. */
function BrowserApprovalSteps({ prompt, hasMarkedSpot }: { prompt: BrowserApprovalPrompt; hasMarkedSpot: boolean }) {
  // Beside the text that is sent, the button it is sent by says nothing.
  const steps = (prompt.sendText ? [] : (prompt.steps ?? [])).map((step) =>
    step.label ? { ...step, label: controlName(step.label) } : step
  );
  const facts = [
    ...(prompt.formFields ?? []).map((field) => ({
      label: controlName(field.label ?? '') || t('field'),
      value: field.value,
    })),
    ...stepFacts(steps, hasMarkedSpot),
  ];
  const target = steps.length || prompt.sendText ? '' : localizeTargetText(controlName(prompt.target));
  return (
    <>
      <ApprovalFacts facts={facts} />
      {target && <p className="approval-text">{spelled(target)}</p>}
    </>
  );
}

/** The files it uploads, whole: name, size and path. */
function BrowserApprovalFiles({ prompt }: { prompt: BrowserApprovalPrompt }) {
  if (!prompt.files?.length) {
    return prompt.paths.map((path) => <ApprovalTarget key={path} main={path} />);
  }
  return (
    <ul className="approval-files">
      {prompt.files.map((file) => {
        const thumb = safeApprovalImageUrl(file.thumbnail);
        return (
          <li key={file.path} className="approval-file-row">
            {thumb && <img className="approval-file-thumb" src={thumb} alt="" />}
            <span className="approval-file">
              <bdi>{spelled(file.name)}</bdi>
              {file.outside && <span className="approval-tag">{t('Outside the project')}</span>}
              <small className="approval-file-meta">
                {fileSize(file.size)} · {spelled(file.path)}
              </small>
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/** A Browser Use submit, post or upload as the approval card: deny, allow just once, or, where the request can be
 *  remembered, always allow. Operator-confirmed actions and real payments only ever ask once. */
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
  // The allow's tooltip: why it takes a click, and that nothing remembers it.
  let note = '';
  if (uploadRisky) note = t('This is not confirmed, so allowing takes a click; Enter does not allow.');
  else if (paymentClickOnly) note = t('Allowing takes a click; Enter does not allow.');
  const everyTime = certainPayment ? t('A payment is asked every time.') : t('This action is asked every time.');
  const scope = prompt.remember ? alwaysAllowNote(requester, prompt.remember.kinds) : '';
  const hint = (...parts: string[]) => parts.filter(Boolean).join(' ') || undefined;
  const [error, setError] = useState<ScreenNotice>('');
  const page = useHandoverPage(prompt, hostSessionId, setError);
  const own = useOwnWords(hostSessionId, prompt.id);
  const draft = `approval:${prompt.id}`;
  const [sendText, setSendText] = useState(() => takeHandedOver<string>(hostSessionId, draft) ?? prompt.sendText ?? '');
  const edited = prompt.sendTextEditable && sendText !== prompt.sendText ? sendText : undefined;
  useHandedOver(hostSessionId, draft, () => edited);
  useConversationReleaseHold(() => edited !== undefined, true);
  const openPage = page.available ? () => void page.show('') : undefined;
  // A request that cannot be remembered offers no 항상 허용.
  const buttons: ApprovalButton[] = [
    { label: t('Approval: Deny'), deny: true, onClick: () => answer(prompt, 'deny') },
    ...(prompt.remember
      ? [
          {
            label: t('Always allow'),
            always: true,
            hint: hint(scope, note),
            onClick: () => answer(prompt, 'always', '', edited),
          },
        ]
      : []),
    {
      label: t('Allow just once'),
      tone: 'primary' as const,
      hint: hint(note, prompt.remember ? '' : everyTime),
      onClick: () => answer(prompt, 'once', '', edited),
    },
  ];
  const surface = surfaceOf(prompt);
  const elsewhere = Boolean(prompt.sessionId && prompt.sessionId !== surface && prompt.sessionId !== hostSessionId);
  // The text itself says what is sent; its page is a click away.
  const snapshot = prompt.sendText ? undefined : parseApprovalPageSnapshot(prompt.snapshot);
  const pageName = prompt.pageTitle?.trim() || grantSite || t('Browser');
  // The box for the person's words ends the card: beside the picture only where nothing comes after it.
  const beside = Boolean(snapshot) && !prompt.details;
  return (
    <ApprovalPrompt
      title={title}
      favicon={safeApprovalImageUrl(prompt.favicon)}
      icon={<Globe />}
      requester={elsewhere ? requester : undefined}
      sessionLink={elsewhere ? { sessionId: prompt.sessionId, label: t('Open session') } : null}
      queue={queueLabel}
      buttons={buttons}
      focus={pointerOnly ? 'deny' : 'primary'}
      enterAllows={!pointerOnly}
      error={error}
      own={own}
      onSend={(words) => answer(prompt, 'deny', words)}
      kind="browser"
    >
      <ApprovalTop
        visual={snapshot && <ApprovalPageSnapshot snapshot={snapshot} label={pageName} onOpen={openPage} />}
        below={beside && <ApprovalOwnWords />}
      >
        <ApprovalWhere name={pageName} address={addressOf(prompt.url)} onOpen={openPage} />
        <BrowserApprovalTarget prompt={prompt} />
        <BrowserApprovalSteps prompt={prompt} hasMarkedSpot={Boolean(snapshot?.targetBox)} />
        <BrowserApprovalFiles prompt={prompt} />
      </ApprovalTop>
      {prompt.sendText &&
        (prompt.sendTextEditable ? (
          <ApprovalTextEditor
            text={sendText}
            payload={prompt.sendText}
            disabled={false}
            settled={false}
            onChange={setSendText}
          />
        ) : (
          <ApprovalWords form="text">
            <p className="approval-text">{spelled(prompt.sendText)}</p>
          </ApprovalWords>
        ))}
      {prompt.sendTextOmitted && (
        <p className="approval-text">
          {t('{{n}} more characters are not shown here. They are sent too.', {
            n: prompt.sendTextOmitted.toLocaleString(),
          })}
        </p>
      )}
      {prompt.sendTextUnread && <p className="approval-text">{t('This card cannot show what is sent.')}</p>}
      {prompt.details && !prompt.sendText && <ApprovalRaw text={prompt.details} />}
      {!beside && <ApprovalOwnWords />}
    </ApprovalPrompt>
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
