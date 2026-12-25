import { Check, Copy, Plus, Search } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';

import type { DesktopApi, DesktopProjectSummary } from '../shared/contract';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { errorMessageText, errorSummary, type ScreenNotice } from './ErrorNotice';
import {
  AutomationAgentPicker,
  ExecutorAgentPicker,
  RoutineNeedsBot,
  RoutineSideGroups,
  RoutineSortChips,
  automationAgentOf,
  automationRunFields,
  executorAgentOf,
  executorRunFields,
  routinePausedText,
  useAutomationAgents,
  useExecutorAgents,
} from './automation-agent-picker';
import { RoomMemberFace } from './agent-room-parts';
import { ChangedElsewhere } from './changed-elsewhere';
import { showDesktopToast, showLocalizedErrorToast } from './notifications';
import { OpenSelect } from './OpenSelect';
import { record, rows } from './record-utils';
import { RoutineItem, relativeTime } from './routine-list-item';
import { WEBHOOK_SORTS, type WebhookSort, routinePaused, useSortChoice, webhookGroups } from './routine-sideview-model';
import { webhookRoutineRows } from './routines-model';
import './routines.css';
import {
  AutomationAttachButton,
  AutomationAttachmentChips,
  AutomationMediaRefusal,
  attachmentsFromRecords,
  type AutomationAttachment,
} from './automation-attachments';
import { automationEditorCwd, automationProjectOptions, useTaskWorkspace } from './automation-editor-support';
import { SidebarPanelAction } from './session-sidebar-sections';
import { EditorDialogFooter, SidebarDialogLayer } from './sidebar-dialog';
import { DialogCloseGlyphs } from './ui/primitives';
import { useSidebarPanelDismiss } from './sidebar-panel-surface';
import { AUTOMATION_FILES_BY_REFERENCE, useSidebarReferences } from './sidebar-reference-cache';
import { copyTextToClipboard } from './text-format';
import { useSidebarCapabilityRunner } from './use-sidebar-capability-runner';
import { CompactSwitch } from './settings/capability-controls';
import type { RecordValue } from './desktop-types';
import { emptyStateHost } from './empty-state-host';

type WebhooksApi = Partial<Pick<DesktopApi, 'invokeCapability' | 'getSnapshot' | 'listProjects' | 'getTaskWorkspace'>>;

const parserOptions = () => [
  { value: 'generic', label: t('Generic JSON') },
  { value: 'github', label: 'GitHub' },
  { value: 'stripe', label: 'Stripe' },
  { value: 'sentry', label: 'Sentry' },
  { value: 'telegram', label: 'Telegram' },
];

/** The display name of a webhook's payload format (its sender). */
export function webhookSourceLabel(parser: string): string {
  return parserOptions().find((option) => option.value === parser)?.label ?? parser;
}

function webhookRowDetail({
  byBot,
  botName,
  executorName,
  row,
  paused,
  secretMissing,
}: {
  byBot: boolean;
  botName: string;
  executorName: string;
  row: { eventAt: number | null; parser: string };
  paused: string;
  secretMissing: boolean;
}): string {
  let event = t('No events');
  if (row.eventAt !== null) {
    event = byBot
      ? t('{{source}} events · Latest {{time}}', {
          source: webhookSourceLabel(row.parser),
          time: relativeTime(row.eventAt),
        })
      : relativeTime(row.eventAt);
  }
  return [byBot ? '' : botName, executorName, event, paused, secretMissing ? t('secret missing') : '']
    .filter(Boolean)
    .join(' · ');
}

interface WebhookDraft {
  name: string;
  description: string;
  parser: string;
  /** The bot it belongs to: each run is a turn in that bot's chat. */
  agent: string;
  /** The sub-agent that does the work first, the bot relaying its result; '' for none. */
  executor: string;
  cwd: string;
  attachments: AutomationAttachment[];
  instructions: string;
  enabled: boolean;
}

function webhookDraft(webhook: RecordValue | undefined, defaultAgent: string): WebhookDraft {
  const source = record(webhook);
  return {
    name: String(source.name || ''),
    description: String(source.description || ''),
    // webhooks.endpoints.parser is nullable and the store's reader treats a missing value as 'github'.
    parser: String(source.parser || 'github'),
    agent: automationAgentOf(webhook, defaultAgent),
    executor: executorAgentOf(webhook),
    cwd: String(source.cwd || ''),
    attachments: attachmentsFromRecords(source.attachments),
    instructions: String(source.instructions || ''),
    enabled: source.enabled !== false,
  };
}

function endpointUrl(publicBase: string, name: string): string {
  return publicBase ? `${publicBase.replace(/\/+$/, '')}/webhook/${encodeURIComponent(name)}` : '';
}

function generateSigningSecret(): string {
  const bytes = new Uint8Array(24);
  if (typeof globalThis.crypto?.getRandomValues !== 'function') {
    throw new Error(t('Secure random generation is unavailable, so a signing secret cannot be created.'));
  }
  globalThis.crypto.getRandomValues(bytes);
  return Array.from(bytes, (value) => value.toString(16).padStart(2, '0')).join('');
}

// Value row of the connection card: title (+ optional note) with an icon-only
// copy on the right, the value in a full-width box underneath.
function ConnectionRow({
  label,
  note,
  value,
  placeholder,
  copied,
  onCopy,
}: {
  label: string;
  note?: string;
  value: string;
  placeholder: string;
  copied: boolean;
  onCopy(): void;
}) {
  return (
    <div className="schedules-field webhook-connection-row">
      <span>{label}</span>
      {note && <small>{note}</small>}
      <button
        type="button"
        className="icon-button webhook-connection-copy"
        disabled={!value}
        onClick={onCopy}
        aria-label={t('Copy {{name}}', { name: label })}
        data-tooltip={t('Copy {{name}}', { name: label })}
      >
        {copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
      </button>
      <div className="webhook-connection-value">
        <code>{value || placeholder}</code>
      </div>
    </div>
  );
}

interface WebhookTestResult {
  ok: boolean;
  status: number;
  /** Stable failure kind from the runtime: relay-unavailable | timeout | network | rejected. */
  code?: string;
  error?: string;
}

// Localized reason for a failed test: the runtime's stable code first, then
// the receiver's known error strings; anything else keeps its raw detail.
function webhookTestError(result: WebhookTestResult): string {
  const error = result.error || '';
  if (result.code === 'relay-unavailable')
    return t('The endpoint URL is not available yet. Wait for the relay to connect.');
  if (result.code === 'timeout') return t('No response within 15 seconds.');
  if (result.code === 'network') return t('Could not reach the endpoint.');
  if (error === 'disabled endpoint') return t('This webhook is turned off. Turn it on, then test again.');
  if (error === 'unknown endpoint') return t('The endpoint does not know this webhook yet. Save it, then test again.');
  if (error === 'invalid signature' || error === 'missing signature') {
    return t('The signature did not match the saved secret.');
  }
  if (error === 'test requires a signing secret')
    return t('This webhook has no signing secret. Regenerate one and save.');
  return errorSummary(error);
}

function webhookTestMessage(result: WebhookTestResult): string {
  if (result.ok) return t('Verified — the endpoint accepted the signature.');
  const error = webhookTestError(result);
  if (result.status) return t('Test failed (HTTP {{status}}): {{error}}', { status: result.status, error });
  return t('Test failed: {{error}}', { error });
}

// Edit-only: signs a test request with the SAVED configuration, so unsaved
// changes that affect signing (a regenerated secret, another payload format)
// block it until Save — `blockedNote` says which.
function WebhookTestRow({
  disabled,
  blockedNote,
  onTest,
}: {
  disabled: boolean;
  blockedNote: string;
  onTest(): Promise<WebhookTestResult>;
}) {
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<WebhookTestResult | null>(null);
  const sendTest = async () => {
    setTesting(true);
    setResult(null);
    try {
      setResult(await onTest());
    } catch (reason) {
      setResult({ ok: false, status: 0, error: errorMessageText(reason) });
    } finally {
      setTesting(false);
    }
  };
  return (
    <div className="schedules-field webhook-connection-row is-action">
      <span>{t('Test delivery')}</span>
      {/* The latest result takes the note's place (status line under the title). */}
      {result && !blockedNote ? (
        <small
          className="webhook-test-result"
          role="status"
          data-ok={String(result.ok)}
          title={!result.ok && result.error ? errorMessageText(result.error) : undefined}
        >
          {webhookTestMessage(result)}
        </small>
      ) : (
        <small>{blockedNote || t('Sends a signed test request to the endpoint URL. No task is run.')}</small>
      )}
      <div className="webhook-connection-value">
        <button
          type="button"
          className="settings-action"
          disabled={testing || disabled || Boolean(blockedNote)}
          aria-busy={testing || undefined}
          onClick={() => void sendTest()}
        >
          {testing ? t('Sending…') : t('Send test')}
        </button>
      </div>
    </div>
  );
}

/** The field whose value was just copied, cleared 1.6s after the last copy. */
function useCopiedField(): [string, (field: string, value: string) => void] {
  const [copiedField, setCopiedField] = useState('');
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(
    () => () => {
      if (timer.current) clearTimeout(timer.current);
    },
    []
  );
  const copyField = (field: string, value: string) => {
    void copyTextToClipboard(value);
    setCopiedField(field);
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopiedField(''), 1600);
  };
  return [copiedField, copyField];
}

function WebhookEditor({
  api,
  draft,
  editing,
  busy,
  projects,
  taskWorkspace,
  publicBase,
  secret,
  error = '',
  notice,
  onCancel,
  onSave,
  onToggle,
  onDelete,
  onTest,
}: {
  api: WebhooksApi | undefined;
  draft: WebhookDraft;
  /** False for a new webhook, and once the opened one is gone: its save makes it again. */
  editing: boolean;
  busy: boolean;
  projects: DesktopProjectSummary[];
  taskWorkspace: string;
  publicBase: string;
  secret: string;
  error?: ScreenNotice;
  notice?: ReactNode;
  onCancel(): void;
  onSave(entry: RecordValue): void;
  /** Resolves whether the stored webhook took the new value. */
  onToggle?(enabled: boolean): Promise<boolean>;
  onDelete?(): void;
  onTest?(): Promise<WebhookTestResult>;
}) {
  const [parser, setParser] = useState(draft.parser);
  const [cwdEdit, setCwdEdit] = useState<string | null>(null);
  const { cwd, shown: shownCwd } = automationEditorCwd(draft.cwd, cwdEdit, taskWorkspace);
  const [attachments, setAttachments] = useState<AutomationAttachment[]>(draft.attachments);
  const [enabled, setEnabled] = useState(draft.enabled);
  // EDIT never reveals the stored secret; rotation mints a replacement that
  // only persists on Save (user decision).
  const [rotated, setRotated] = useState('');
  const saved = Boolean(draft.name);
  // Fields that change how a test is signed must be saved before testing.
  const unsavedSigning = () => {
    if (rotated) return t('Save first to test the new secret.');
    if (parser !== draft.parser) return t('Save first to test the new payload format.');
    return '';
  };
  // Uncontrolled name input + shadow state so the endpoint URL previews live
  // while typing (FormData still reads the input on submit).
  const [urlName, setUrlName] = useState(draft.name);
  const [copiedField, copyField] = useCopiedField();
  const previewUrl = urlName.trim() ? endpointUrl(publicBase, urlName.trim()) : '';
  const shownUrl = editing ? endpointUrl(publicBase, draft.name) : previewUrl;
  const [agent, setAgent] = useState(draft.agent);
  const [executor, setExecutor] = useState(draft.executor);
  const [formError, setFormError] = useState<ScreenNotice>('');
  const projectOptions = automationProjectOptions(projects, shownCwd);
  return (
    <SidebarDialogLayer onClose={onCancel}>
      <section
        className="schedules-dialog webhooks-editor-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="webhooks-dialog-title"
      >
        <header>
          <h2 id="webhooks-dialog-title">{saved ? t('Edit webhook') : t('Create webhook')}</h2>
          <div className="schedules-dialog-header-actions">
            <CompactSwitch
              label={t('Enabled')}
              checked={enabled}
              disabled={busy}
              onChange={(next) => {
                setEnabled(next);
                if (!editing || !onToggle) return;
                // A refused toggle left the stored value, so Save must not write the flipped one.
                void onToggle(next).then((applied) => {
                  if (!applied) setEnabled(!next);
                });
              }}
            />
            <button type="button" aria-label={t('Close webhook editor')} onClick={onCancel}>
              <DialogCloseGlyphs />
            </button>
          </div>
        </header>
        <form
          onSubmit={(event: FormEvent<HTMLFormElement>) => {
            event.preventDefault();
            const data = new FormData(event.currentTarget);
            const text = (name: string) => String(data.get(name) || '').trim();
            // The stored secret went with the webhook; one made again needs its own.
            if (saved && !editing && !rotated) {
              setFormError(t('This webhook has no signing secret. Regenerate one and save.'));
              return;
            }
            setFormError('');
            // A NEW webhook persists the displayed pre-minted secret; an EDIT
            // sends a secret only after an explicit Regenerate (the store
            // preserves the existing secret on plain overwrite).
            const effectiveSecret = saved ? rotated : secret;
            onSave({
              name: editing ? draft.name : text('webhook-name'),
              description: draft.description,
              parser,
              // Session-only delivery (user decision, schedules parity): every
              // webhook fire runs as a fresh New-task session — no channel
              // target, so saving a legacy channel webhook converts it.
              ...automationRunFields(agent),
              ...executorRunFields(executor),
              ...(cwd ? { cwd } : {}),
              ...(attachments.length ? { attachments } : {}),
              ...(effectiveSecret ? { secret: effectiveSecret } : {}),
              instructions: text('webhook-instructions'),
              enabled,
              ...(editing ? { overwrite: true } : {}),
            });
          }}
        >
          <label className="schedules-field">
            <span>{t('Name')}</span>
            <small>{t('Used in the endpoint URL and webhook lists.')}</small>
            <input
              name="webhook-name"
              defaultValue={draft.name}
              placeholder="github-issues"
              required
              // biome-ignore lint/a11y/noAutofocus: focuses the first field of the dialog on open
              autoFocus
              disabled={busy || editing}
              maxLength={64}
              onChange={(event) => setUrlName(event.currentTarget.value)}
            />
          </label>
          <div className="schedules-composer">
            <textarea
              name="webhook-instructions"
              defaultValue={draft.instructions}
              required
              disabled={busy}
              placeholder={t('What should happen when this webhook fires?')}
              aria-label={t('Webhook instructions')}
            />
            <AutomationAttachmentChips attachments={attachments} disabled={busy} onChange={setAttachments} />
            <div className="composer-footer schedules-composer-footer">
              <AutomationAttachButton
                attachments={attachments}
                disabled={busy}
                ariaLabel={t('Attach files to this webhook')}
                onChange={setAttachments}
                onError={setFormError}
              />
              <AutomationAgentPicker
                api={api}
                value={agent}
                disabled={busy}
                ariaLabel={t('Webhook bot')}
                onChange={(next) => {
                  setAgent(next);
                  setFormError('');
                }}
              />
            </div>
          </div>
          <AutomationMediaRefusal api={api} attachments={attachments} agent={agent} executor={executor} />
          <div className="schedules-field">
            <span>{t('Project')}</span>
            <small>{t('Project used for each run.')}</small>
            <div className="schedules-frequency">
              <OpenSelect
                ariaLabel={t('Webhook project')}
                value={shownCwd || '__none__'}
                disabled={busy}
                options={projectOptions}
                onChange={(next) => setCwdEdit(next === '__none__' ? '' : next)}
              />
            </div>
          </div>
          <div className="schedules-field">
            <span>{t('Executor')}</span>
            <small>{t('A sub-agent does the work first and the bot relays its result.')}</small>
            <div className="schedules-frequency">
              <ExecutorAgentPicker
                api={api}
                value={executor}
                disabled={busy}
                ariaLabel={t('Webhook executor')}
                onChange={(next) => {
                  setExecutor(next);
                  setFormError('');
                }}
              />
            </div>
          </div>
          <div className="schedules-field">
            <span>{t('Payload format')}</span>
            <small>{t('How the request body is interpreted.')}</small>
            <div className="schedules-frequency">
              <OpenSelect
                ariaLabel={t('Webhook payload format')}
                value={parser}
                disabled={busy}
                options={parserOptions()}
                onChange={setParser}
              />
            </div>
          </div>
          {/* Connection details (user decision): the endpoint URL stays
            visible; the signing secret shows only when freshly minted —
            create pre-mints it, edit offers Regenerate instead. */}
          <div className="schedules-field">
            <span>{t('Connection')}</span>
            <small>{t('Register these with the external service.')}</small>
            {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: labels the plain details container for assistive tech; adding a role would change semantics */}
            <div className="webhook-connection" aria-label={t('Connection details')}>
              <ConnectionRow
                label={t('Endpoint URL')}
                value={shownUrl}
                placeholder={
                  publicBase
                    ? t('Type a name to preview the endpoint URL')
                    : t('URL appears once the runtime connects to the relay')
                }
                copied={copiedField === 'url'}
                onCopy={() => copyField('url', shownUrl)}
              />
              {saved && !rotated && (
                <div className="schedules-field webhook-connection-row is-action">
                  <span>{t('Signing secret')}</span>
                  <small>{t('The saved secret stays hidden. Regenerate it to create a new one.')}</small>
                  <div className="webhook-connection-value">
                    <button
                      type="button"
                      className="settings-action"
                      disabled={busy}
                      onClick={() => {
                        try {
                          setRotated(generateSigningSecret());
                        } catch (reason) {
                          setFormError({ failed: t("Couldn't create a new secret."), error: reason });
                        }
                      }}
                    >
                      {t('Regenerate secret')}
                    </button>
                  </div>
                </div>
              )}
              {!(saved && !rotated) && (
                <ConnectionRow
                  label={t('Signing secret')}
                  note={t('Sign requests with this secret — copy it now.')}
                  value={saved ? rotated : secret}
                  placeholder={t('Secret unavailable')}
                  copied={copiedField === 'secret'}
                  onCopy={() => copyField('secret', saved ? rotated : secret)}
                />
              )}
              {editing && onTest && (
                <WebhookTestRow disabled={busy || !shownUrl} blockedNote={unsavedSigning()} onTest={onTest} />
              )}
            </div>
          </div>
          <div className="schedules-field">
            <small>
              {t(
                "Saving lets this webhook's runs act without asking, within the bot's permissions. Payments and permanent deletes are never done in runs."
              )}
            </small>
          </div>
          <EditorDialogFooter
            error={formError || error}
            notice={notice}
            busy={busy}
            onCancel={onCancel}
            onDelete={editing ? onDelete : undefined}
          />
        </form>
      </section>
    </SidebarDialogLayer>
  );
}

// Projects can arrive on a later push. They don't gate the webhook list or saves.
const WEBHOOK_REFERENCE_KEYS = ['channelSetup'] as const;
const PROJECT_REFERENCE_KEYS = ['projects'] as const;

// Inbound-webhooks panel (rail -> Webhooks): the Schedules grammar — a
// compact session-panel list with search, drag reorder, and a popup editor.
export function WebhooksPane({
  api = window.mixdogDesktop,
  active = true,
  runningNames,
}: {
  api?: WebhooksApi;
  active?: boolean;
  runningNames?: ReadonlySet<string>;
}) {
  // Cached seed → no loading cover on a warm first visit; the secret itself is
  // never cached (it is minted or rotated in the editor, never read back).
  const { values, loading, completeMutation } = useSidebarReferences(api, WEBHOOK_REFERENCE_KEYS, active);
  const setup = values.channelSetup;
  // Routines are bot-based: with no bot at all, none can be made.
  const bots = useAutomationAgents(api, active);
  const noBot = bots.ready && bots.members.length === 0;
  const defaultAgent = bots.members[0]?.id ?? '';
  const executors = useExecutorAgents(api, active);
  const {
    values: { projects },
  } = useSidebarReferences(api, PROJECT_REFERENCE_KEYS, active);
  const taskWorkspace = useTaskWorkspace(api, active);
  const { pending, error, setError, run } = useSidebarCapabilityRunner({
    api,
    completeMutation,
    toastScope: 'webhook',
  });
  const [query, setQuery] = useState('');
  const [editor, setEditor] = useState<{
    id: number;
    name: string;
    draft: WebhookDraft;
    secret: string;
    hadBot: boolean;
  } | null>(null);
  const nextEditorId = useRef(0);
  // An editor opened while there was a bot keeps what was typed when another client deletes the last one.
  const editorBlocked = noBot && !editor?.hadBot;
  useEffect(() => {
    if (editor && !editor.hadBot && bots.ready && !noBot)
      setEditor((current) => (current === editor ? { ...editor, hadBot: true } : current));
  }, [bots.ready, noBot, editor]);
  // The committed editor, read when a save settles after it closed (or the pane unmounted).
  const shownEditor = useRef(editor);
  useLayoutEffect(() => {
    shownEditor.current = editor;
    return () => {
      shownEditor.current = null;
    };
  }, [editor]);
  // The editor portals to document.body: a hidden panel must never leave that
  // layer interactive above the workspace (search state stays).
  useSidebarPanelDismiss(active, () => {
    setEditor(null);
  });
  const busy = Boolean(pending) || loading;

  const webhooks = rows(setup.webhooks);
  const stored = editor?.name ? webhooks.find((row) => row.name === editor.name) : undefined;
  const gone = Boolean(editor?.name) && !stored;
  const storedDraft = editor && stored ? webhookDraft(stored, editor.draft.agent) : undefined;
  const changedElsewhere =
    !busy && editor !== null && (gone || (storedDraft && JSON.stringify(storedDraft) !== JSON.stringify(editor.draft)));
  const [sort, setSort] = useSortChoice<WebhookSort>('mixdog.sidebar-sort.webhooks.v1', WEBHOOK_SORTS, 'recent');
  const [runningName, setRunningName] = useState('');
  // "Run now" re-runs the latest received event in the owner bot's chat.
  const runNow = async (name: string) => {
    if (!api?.invokeCapability || runningName) return;
    setRunningName(name);
    try {
      await api.invokeCapability({ capability: 'runWebhookNow', args: [name] });
      showDesktopToast(t('"{{name}}" finished. Its result is in the bot\'s chat.', { name }), 'success');
    } catch (reason) {
      showLocalizedErrorToast(reason, {
        scope: `webhook:run:${name}`,
        fallback: t('Couldn\'t run "{{name}}".', { name }),
      });
    } finally {
      setRunningName('');
      void completeMutation('runWebhookNow');
    }
  };
  const publicBase = String(record(setup.webhook).publicUrl || '');
  const text = query.trim().toLowerCase();
  const visible = webhooks.filter((webhook) => {
    if (!text) return true;
    const executor = executorAgentOf(webhook);
    return [
      webhook.name,
      webhook.description,
      webhook.parser,
      bots.label(automationAgentOf(webhook)).name,
      executor && executors.label(executor),
    ]
      .map((value) => String(value || '').toLowerCase())
      .join(' ')
      .includes(text);
  });
  const saveWebhook = async (entry: RecordValue) => {
    const submitted = editor;
    const result = await run('saveWebhook', [entry, AUTOMATION_FILES_BY_REFERENCE], {
      showErrorInline: () => submitted !== null && shownEditor.current === submitted,
    });
    if (result === undefined) return;
    setEditor(null);
  };
  // Edit never reads the stored secret (user decision): rotation via the
  // editor's Regenerate button is the only way to obtain a copyable value.
  const openEditor = (name: string, draft: WebhookDraft, secret = '') => {
    setError('');
    setEditor({ id: ++nextEditorId.current, name, draft, secret, hadBot: false });
  };

  return (
    <div
      className="schedules-pane stable-surface-preserved stable-takeover-surface"
      data-surface-active={active ? 'true' : 'false'}
      inert={active ? undefined : true}
      aria-hidden={active ? undefined : true}
    >
      <div className="schedules-page">
        {/* Title and primary action live in the sidebar panel header. */}
        {!noBot && (
          <SidebarPanelAction
            active={active}
            label={t('New webhook')}
            icon={Plus}
            className="webhooks-add"
            disabled={busy}
            onClick={() => {
              setError('');
              // Pre-mint the signing secret so the popup shows URL + secret with
              // copy buttons BEFORE the first save (user decision).
              try {
                openEditor('', webhookDraft(undefined, defaultAgent), generateSigningSecret());
              } catch (reason) {
                showLocalizedErrorToast(reason, { scope: 'webhook:secret' });
              }
            }}
          />
        )}
        <div className="schedules-search">
          <Search size={14} aria-hidden="true" />
          <input
            aria-label={t('Search webhooks')}
            placeholder={t('Search webhooks…')}
            value={query}
            onChange={(event) => setQuery(event.currentTarget.value)}
          />
        </div>
        {active && editor && editorBlocked && (
          <SidebarDialogLayer onClose={() => setEditor(null)}>
            <section className="schedules-dialog" role="dialog" aria-modal="true" aria-label={t('New webhook')}>
              <RoutineNeedsBot />
            </section>
          </SidebarDialogLayer>
        )}
        {active && editor && !editorBlocked && (
          <WebhookEditor
            api={api}
            key={editor.id}
            draft={editor.draft}
            editing={Boolean(stored)}
            busy={busy}
            projects={projects}
            taskWorkspace={taskWorkspace}
            publicBase={publicBase}
            secret={editor.secret}
            error={error}
            notice={
              changedElsewhere && (
                <ChangedElsewhere onReload={storedDraft && (() => openEditor(editor.name, storedDraft))} />
              )
            }
            onCancel={() => {
              setError('');
              setEditor(null);
            }}
            onDelete={
              editor.name
                ? () => {
                    const name = editor.name;
                    setEditor(null);
                    void run('deleteWebhook', [name], 'toast');
                  }
                : undefined
            }
            onTest={
              editor.name
                ? async () => {
                    const result = await api.invokeCapability?.<WebhookTestResult>({
                      capability: 'testWebhook',
                      args: [editor.name],
                    });
                    return result?.value ?? { ok: false, status: 0, error: '' };
                  }
                : undefined
            }
            onSave={(entry) => void saveWebhook(entry)}
            onToggle={async (enabled) => {
              if ((await run('setWebhookEnabled', [editor.name, enabled], 'toast')) === undefined) return false;
              setEditor((current) =>
                current?.id === editor.id ? { ...current, draft: { ...current.draft, enabled } } : current
              );
              return true;
            }}
          />
        )}
        {loading && <InitialSurface />}
        {!loading && !noBot && webhooks.length > 0 && (
          <RoutineSortChips
            value={sort}
            options={[
              { value: 'recent', label: t('Latest event') },
              { value: 'bot', label: t('By bot') },
            ]}
            onChange={setSort}
          />
        )}
        {!loading && noBot && <RoutineNeedsBot />}
        {!loading && visible.length > 0 && (
          <RoutineSideGroups
            groups={webhookGroups(
              visible,
              sort,
              bots.members.map((member) => member.id)
            )}
            title={() => ''}
            bot={bots.label}
          >
            {(webhook) => {
              const name = String(webhook.name);
              const owner = automationAgentOf(webhook);
              const bot = bots.label(owner);
              // webhookRoutineRows keeps the routine tab's state (last run, auto-pause).
              const row = webhookRoutineRows([webhook], owner)[0];
              const executor = executorAgentOf(webhook);
              const detail = webhookRowDetail({
                byBot: sort === 'bot',
                botName: bot.name,
                executorName: executor ? executors.label(executor) : '',
                row,
                paused: routinePausedText(webhook, row.pausedAfter),
                secretMissing: webhook.secretSet !== true,
              });
              return (
                <RoutineItem
                  key={name}
                  name={name}
                  enabled={row.enabled}
                  held={routinePaused(webhook)}
                  last={row.last}
                  detail={detail}
                  health={row}
                  runBlocked={row.hasPayload ? '' : t('No payload received yet.')}
                  leading={
                    sort === 'bot' ? undefined : <RoomMemberFace member={bot} className="automation-agent-face" />
                  }
                  running={runningNames?.has(name) === true || runningName === name}
                  busy={busy}
                  onOpen={() => openEditor(name, webhookDraft(webhook, defaultAgent))}
                  onToggle={(enabled) => void run('setWebhookEnabled', [name, enabled], 'toast')}
                  onRun={() => void runNow(name)}
                  onRetryDelivery={() => void run('retryRoutineDelivery', ['webhook', name], 'toast')}
                  onDelete={() => void run('deleteWebhook', [name], 'toast')}
                />
              );
            }}
          </RoutineSideGroups>
        )}
        {!loading && !noBot && visible.length === 0 && (
          <div className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
            <p>{t('No webhooks.')}</p>
          </div>
        )}
      </div>
    </div>
  );
}
