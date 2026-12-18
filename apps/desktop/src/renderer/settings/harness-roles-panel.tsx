import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { MIXY_AGENT_ID } from '../../shared/agent-contacts';
import {
  WORKFLOW_AGENT_KIND,
  isContactAgentId,
} from '../../shared/core-src/runtime/shared/agent-route-config.mjs';
import { ErrorNotice, errorMessageText } from '../ErrorNotice';
import { showLocalizedErrorToast } from '../desktop-toasts';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { record } from '../record-utils';
import { subscribeSetupChanges } from '../setup-change-refresh';
import { ActionButton, Group, ListEmpty } from './capability-controls';
import { type PanelContext, type RecordValue, text } from './capability-data';
import {
  HarnessAccordionRow,
  HarnessAddButton,
  HarnessMarkdownEditor,
  HarnessModalDialog,
  HarnessPageShell,
} from './harness-shared';
import { type HarnessController, useHarnessController } from './harness-state';
import type { InstructionFile } from './harness-types';
import { InstructionBadges } from './instruction-editor';
import './harness-panels-flow-roles.css';

const LEAD_ROLE_IDS = ['lead', 'lead-progress', 'lead-identity'] as const;
const BOT_ROLE_IDS = ['bot', 'bot-progress'] as const;
const BUILTIN_WORKER_ORDER = [
  'worker',
  'heavy-worker',
  'reviewer',
  'advisor',
  'front-worker',
  'writer',
  'maintainer',
  'security',
] as const;

// Mirrors `FIXED_SLOTS` and `STARTERS` in `native/core/crates/mixdog-core-agents/src/agents/files.rs`;
// `listAgents` emits `custom: true` for starters, so IDs distinguish resettable shipped roles from user agents.
const SHIPPED_AGENT_IDS: ReadonlySet<string> = new Set([...BUILTIN_WORKER_ORDER, 'explore']);
// `kind` is rejected on existing agents (`edit.rs:requested_kind`), and omitting `route`, `avatar`,
// and `connectors` preserves the stored values without pinning Main fallback routes or triggering checks.
const OMITTED_AGENT_SAVE_KEYS: ReadonlySet<string> = new Set([
  'kind',
  'route',
  'routeConfigured',
  'avatar',
  'connectors',
  'revision',
  'path',
  'custom',
  'userOverride',
  'disabled',
]);

// InstructionBadges narrows group to legacy tabs; it only reads modified and problem.
function toBadgeFile(file: InstructionFile) {
  return { ...file, group: 'delegation' as const };
}

function roleFileTitle(item: InstructionFile): string {
  switch (item.id) {
    case 'lead':
      return item.label === 'Lead' || !item.label ? t('Common rules') : item.label;
    case 'lead-progress':
      return item.label === 'Lead Progress' || !item.label ? t('Progress and reports') : item.label;
    case 'lead-identity':
      return item.label === 'Lead Identity' || !item.label ? t('Identity') : item.label;
    case 'mixy':
      return item.label === 'Mixy' || !item.label ? t('Common rules') : item.label;
    case 'bot':
      return item.label === 'Bot' || !item.label ? t('Common rules') : item.label;
    case 'bot-progress':
      return item.label === 'Bot Progress' || !item.label ? t('Progress and reports') : item.label;
    case 'agent':
      return item.label === 'Agent' || !item.label ? t('Common rules') : item.label;
    case 'explorer':
      return item.label === 'Explorer' || !item.label ? ['Explore', t('Read-only')].join(' · ') : item.label;
    default:
      return item.label || item.id;
  }
}

function roleFileHint(id: string): string | undefined {
  switch (id) {
    case 'lead':
      return t('Includes bots and Mixy');
    case 'bot':
    case 'bot-progress':
      return t('Includes Mixy');
    case 'agent':
      return t('Excludes Explore');
    default:
      return undefined;
  }
}

function canEnableAgent(agent: RecordValue): boolean {
  if (agent.routeConfigured !== true) return false;
  const route = record(agent.route);
  return Boolean(text(route.provider) && text(route.model));
}

function isShippedAgent(row: RecordValue): boolean {
  if (row.locked === true || row.custom === false) return true;
  return SHIPPED_AGENT_IDS.has(text(row.id).toLowerCase());
}

function agentDisplayName(row: RecordValue): string {
  return text(row.name) || text(record(row.definition).name) || text(row.label) || text(row.id);
}

function isAgentDefinitionConflict(reason: unknown): boolean {
  const code = (reason as { code?: unknown } | null)?.code;
  return code === 'AGENT_DEFINITION_CONFLICT' || /AGENT_DEFINITION_CONFLICT/.test(errorMessageText(reason));
}

function buildAgentSavePayload(
  id: string,
  loaded: RecordValue,
  persona: string,
  body: string,
  revision: string
): RecordValue {
  const preserved = Object.fromEntries(Object.entries(loaded).filter(([key]) => !OMITTED_AGENT_SAVE_KEYS.has(key)));
  return {
    ...preserved,
    id,
    name: typeof loaded.name === 'string' && loaded.name.trim() ? loaded.name : id,
    description: typeof loaded.description === 'string' ? loaded.description : '',
    persona: persona.trim(),
    body: body.trim(),
    ...(revision ? { expectedRevision: revision } : {}),
  };
}

function RoleInstructionRow({
  item,
  controller,
  routeDisabled,
  canEnableRoute,
  onToggleRoute,
}: {
  item: InstructionFile;
  controller: HarnessController;
  routeDisabled?: boolean;
  canEnableRoute?: boolean;
  onToggleRoute?: (enabled: boolean) => void;
}) {
  const title = roleFileTitle(item);
  const hint = roleFileHint(item.id);
  const disabled = onToggleRoute ? routeDisabled === true : controller.isBlockDisabled('role', item.id);
  const [expanded, setExpanded] = useState(false);
  const [body, setBody] = useState(item.body);
  const [base, setBase] = useState(() => ({ body: item.body, revision: item.revision }));

  const mountedRef = useRef(true);
  const itemRef = useRef(item);
  itemRef.current = item;
  const syncAfterRef = useRef<InstructionFile | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const adopt = useCallback((next: InstructionFile) => {
    setBody(next.body);
    setBase({ body: next.body, revision: next.revision });
  }, []);

  const syncWithLatest = useCallback(
    (before: InstructionFile) => {
      if (itemRef.current !== before) {
        syncAfterRef.current = null;
        adopt(itemRef.current);
      } else {
        syncAfterRef.current = before;
      }
    },
    [adopt]
  );

  useEffect(() => {
    if (syncAfterRef.current) {
      if (item === syncAfterRef.current) return;
      syncAfterRef.current = null;
      adopt(item);
      return;
    }
    if (item.revision === base.revision && item.body === base.body) return;
    if (!expanded || body.trim() === base.body.trim()) adopt(item);
  }, [adopt, base.body, base.revision, body, expanded, item]);
  const handleExpandedChange = (next: boolean) => {
    syncAfterRef.current = null;
    if (next) adopt(itemRef.current);
    setExpanded(next);
  };

  const handleSave = async () => {
    const before = itemRef.current;
    const outcome = await controller.saveInstruction({
      group: 'role',
      id: item.id,
      body,
      expectedRevision: base.revision || undefined,
    });
    if (!mountedRef.current) return;
    if (outcome.ok && outcome.value) {
      syncAfterRef.current = null;
      adopt(outcome.value);
    } else if (!outcome.ok && outcome.conflict) {
      syncWithLatest(before);
    }
  };

  const handleReset = async () => {
    const before = itemRef.current;
    const outcome = await controller.resetInstruction('role', item.id, base.revision || undefined);
    if (!mountedRef.current) return;
    if (outcome.ok && outcome.value) {
      syncAfterRef.current = null;
      adopt(outcome.value);
    } else if (!outcome.ok && outcome.conflict) {
      syncWithLatest(before);
    }
  };

  return (
    <HarnessAccordionRow
      title={title}
      hint={hint}
      badges={<InstructionBadges file={toBadgeFile(item)} />}
      disabled={disabled}
      expanded={expanded}
      onExpandedChange={handleExpandedChange}
      toggle={{
        checked: !disabled,
        disabled: controller.busy || (Boolean(onToggleRoute) && disabled && !canEnableRoute),
        optimistic: false,
        onChange: (enabled) => {
          if (onToggleRoute) onToggleRoute(enabled);
          else void controller.toggleBlock('role', item.id, enabled);
        },
      }}
    >
      <HarnessMarkdownEditor
        name={`role-body-${item.id}`}
        ariaLabel={t('{{name}} instructions', { name: title })}
        value={body}
        onChange={setBody}
        dirty={body.trim() !== base.body.trim()}
        valid={Boolean(body.trim())}
        busy={controller.busy}
        onSave={handleSave}
        onCancel={() => {
          syncAfterRef.current = null;
          setExpanded(false);
        }}
        onReset={handleReset}
        canReset={item.userOverride}
        resetTitle={t('Reset to default?')}
        resetDescription={t('{{name}} instructions return to the built-in text. Your edits are removed.', {
          name: title,
        })}
      />
    </HarnessAccordionRow>
  );
}

function MixyProfileFieldRow({
  title,
  name,
  ariaLabel,
  getCapability,
  saveCapability,
  isPersona = false,
  context,
  controller,
}: {
  title: string;
  name: string;
  ariaLabel: string;
  getCapability: 'getLeadAgentBody' | 'getLeadPersona';
  saveCapability: 'saveLeadAgentBody' | 'saveLeadPersona';
  isPersona?: boolean;
  context: PanelContext;
  controller: HarnessController;
}) {
  const [expanded, setExpanded] = useState(false);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [loadError, setLoadError] = useState('');
  const [loaded, setLoaded] = useState(false);
  const [value, setValue] = useState('');
  const [base, setBase] = useState('');

  const mountedRef = useRef(true);
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;
  const dirtyRef = useRef(false);
  dirtyRef.current = value.trim() !== base.trim();
  const selfMutatingRef = useRef(false);
  const loadSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadSeqRef.current += 1;
    };
  }, []);

  const loadValue = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    setLoadError('');
    try {
      const raw = await context.run<string>(getCapability, [], 'mixy-profile-load', false, true);
      if (!mountedRef.current || seq !== loadSeqRef.current || !expandedRef.current) return;
      if (raw === undefined) {
        setLoadError(t("Couldn't load agent."));
        return;
      }
      const next = typeof raw === 'string' ? raw : '';
      setValue(next);
      setBase(next);
      setLoaded(true);
    } catch (reason) {
      if (!mountedRef.current || seq !== loadSeqRef.current || !expandedRef.current) return;
      setLoadError(errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === loadSeqRef.current) setLoading(false);
    }
  }, [context, getCapability]);

  useEffect(() => {
    if (context.active === false) return undefined;
    return subscribeSetupChanges(() => {
      if (!selfMutatingRef.current && expandedRef.current && !dirtyRef.current) void loadValue();
    });
  }, [context.active, loadValue]);

  const handleExpandedChange = (next: boolean) => {
    expandedRef.current = next;
    setExpanded(next);
    if (next) {
      void loadValue();
    } else {
      loadSeqRef.current += 1;
      setLoading(false);
      setLoadError('');
      setLoaded(false);
    }
  };

  const commit = async (nextText: string) => {
    setSaving(true);
    selfMutatingRef.current = true;
    try {
      const saved = await context.run<string>(saveCapability, [nextText]);
      if (!mountedRef.current || saved === undefined) return;
      const adopted = typeof saved === 'string' ? saved : nextText;
      setValue(adopted);
      setBase(adopted);
    } finally {
      selfMutatingRef.current = false;
      if (mountedRef.current) setSaving(false);
    }
  };

  const busy = saving || controller.busy;
  const dirty = value.trim() !== base.trim();

  return (
    <HarnessAccordionRow title={title} collapsible expanded={expanded} onExpandedChange={handleExpandedChange}>
      {loading && !loaded && (
        <p className="harness-preview-status" role="status">
          {t('Loading…')}
        </p>
      )}
      {!loading && loadError && (
        <ErrorNotice failed={t("Couldn't load agent.")} error={loadError} role="status" onRetry={() => void loadValue()} />
      )}
      {loaded && (
        <HarnessMarkdownEditor
          name={name}
          ariaLabel={ariaLabel}
          className={isPersona ? 'harness-persona-editor' : undefined}
          rows={isPersona ? 3 : undefined}
          value={value}
          onChange={setValue}
          dirty={dirty}
          valid
          busy={busy}
          onSave={() => commit(value.trim())}
          onCancel={() => handleExpandedChange(false)}
          onReset={() => commit('')}
          canReset={Boolean(base.trim())}
          resetTitle={t('Reset to default?')}
        />
      )}
    </HarnessAccordionRow>
  );
}

function AgentDefinitionRow({
  agent,
  context,
  controller,
  allowToggle = false,
  allowDelete = true,
  onToggleEnabled,
}: {
  agent: RecordValue;
  context: PanelContext;
  controller: HarnessController;
  allowToggle?: boolean;
  allowDelete?: boolean;
  onToggleEnabled?: (id: string, enabled: boolean) => void;
}) {
  const id = text(agent.id);
  const rawName = agentDisplayName(agent);
  const title = id.toLowerCase() === 'explore' ? ['Explore', t('Read-only')].join(' · ') : rawName;
  const shipped = isShippedAgent(agent);
  const agentDisabled = allowToggle && agent.disabled === true;
  const enableAllowed = !agentDisabled || canEnableAgent(agent);
  const [expanded, setExpanded] = useState(false);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [loadError, setLoadError] = useState('');
  const [loaded, setLoaded] = useState<RecordValue | null>(null);
  const [persona, setPersona] = useState('');
  const [body, setBody] = useState('');
  const [base, setBase] = useState({ persona: '', body: '', revision: '' });

  const mountedRef = useRef(true);
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;
  const loadSeqRef = useRef(0);
  const dirtyRef = useRef(false);
  dirtyRef.current = persona.trim() !== base.persona.trim() || body.trim() !== base.body.trim();
  const selfMutatingRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadSeqRef.current += 1;
    };
  }, []);

  const adopt = useCallback((definition: RecordValue) => {
    const nextPersona = typeof definition.persona === 'string' ? definition.persona : '';
    const nextBody = typeof definition.body === 'string' ? definition.body : '';
    const nextRevision = typeof definition.revision === 'string' ? definition.revision : '';
    setLoaded(definition);
    setPersona(nextPersona);
    setBody(nextBody);
    setBase({ persona: nextPersona, body: nextBody, revision: nextRevision });
  }, []);

  const loadDefinition = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    setLoadError('');
    try {
      const raw = await context.run<RecordValue>('getAgentDefinition', [id], 'agent-load', false, true);
      if (!mountedRef.current || seq !== loadSeqRef.current || !expandedRef.current) return;
      if (raw === undefined) {
        setLoadError(t("Couldn't load agent."));
        return;
      }
      adopt(record(raw));
    } catch (reason) {
      if (!mountedRef.current || seq !== loadSeqRef.current || !expandedRef.current) return;
      setLoadError(errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === loadSeqRef.current) setLoading(false);
    }
  }, [adopt, context, id]);

  useEffect(() => {
    if (context.active === false) return undefined;
    return subscribeSetupChanges(() => {
      if (!selfMutatingRef.current && expandedRef.current && !dirtyRef.current) void loadDefinition();
    });
  }, [context.active, loadDefinition]);

  const handleExpandedChange = (next: boolean) => {
    expandedRef.current = next;
    setExpanded(next);
    if (next) {
      void loadDefinition();
    } else {
      loadSeqRef.current += 1;
      setLoading(false);
      setLoadError('');
      setLoaded(null);
    }
  };

  const handleSave = async () => {
    if (!loaded || id.toLowerCase() === MIXY_AGENT_ID) return;
    const payload = buildAgentSavePayload(id, loaded, persona, body, base.revision);
    setSaving(true);
    selfMutatingRef.current = true;
    try {
      const saved = await context.run<RecordValue>('saveAgentDefinition', [payload], 'agent-save', false, false, 'throw');
      if (!mountedRef.current || saved === undefined) return;
      const next = record(saved);
      adopt(
        Object.keys(next).length > 0
          ? { ...loaded, ...next }
          : { ...loaded, persona: persona.trim(), body: body.trim(), userOverride: true }
      );
      await controller.reload();
    } catch (reason) {
      if (!mountedRef.current) return;
      if (isAgentDefinitionConflict(reason)) {
        if (expandedRef.current) await loadDefinition();
        context.notice(
          t('This definition was changed elsewhere. The latest version is loaded; apply your change again.'),
          'warn'
        );
        void controller.reload();
      } else {
        showLocalizedErrorToast(reason, { scope: 'harness' });
      }
    } finally {
      selfMutatingRef.current = false;
      if (mountedRef.current) setSaving(false);
    }
  };

  const handleReset = async () => {
    if (!shipped || id.toLowerCase() === MIXY_AGENT_ID) return;
    selfMutatingRef.current = true;
    try {
      const result = await context.run<RecordValue>('resetAgentDefinition', [id]);
      if (!mountedRef.current || result === undefined) return;
      const next = record(result);
      if (Object.keys(next).length > 0) adopt(next);
      else if (expandedRef.current) await loadDefinition();
      await controller.reload();
    } finally {
      selfMutatingRef.current = false;
    }
  };

  const handleDelete = async () => {
    if (!allowDelete || shipped || id.toLowerCase() === MIXY_AGENT_ID) return;
    selfMutatingRef.current = true;
    try {
      const result = await context.run('deleteAgentDefinition', [id]);
      if (!mountedRef.current || result === undefined) return;
      expandedRef.current = false;
      setExpanded(false);
      setLoaded(null);
      await controller.reload();
    } finally {
      selfMutatingRef.current = false;
    }
  };
  const userOverride = loaded ? loaded.userOverride === true : agent.userOverride === true;
  const modified = shipped && userOverride;
  const dirty = persona.trim() !== base.persona.trim() || body.trim() !== base.body.trim();
  const busy = saving || controller.busy;

  return (
    <HarnessAccordionRow
      title={title}
      badges={modified ? <span className="settings-status settings-status--warning">{t('Modified')}</span> : undefined}
      disabled={agentDisabled}
      collapsible
      expanded={expanded}
      onExpandedChange={handleExpandedChange}
      toggle={
        allowToggle && onToggleEnabled
          ? {
              checked: !agentDisabled,
              disabled: busy || !enableAllowed,
              optimistic: false,
              onChange: (enabled) => onToggleEnabled(id, enabled),
            }
          : undefined
      }
    >
      {loading && !loaded && (
        <p className="harness-preview-status" role="status">
          {t('Loading…')}
        </p>
      )}
      {!loading && loadError && (
        <ErrorNotice failed={t("Couldn't load agent.")} error={loadError} role="status" onRetry={() => void loadDefinition()} />
      )}
      {loaded && (
        <HarnessMarkdownEditor
          name={`agent-body-${id}`}
          bodyLabel={t('Instructions')}
          ariaLabel={t('{{name}} instructions', { name: rawName })}
          value={body}
          onChange={setBody}
          footer={
            <label className="harness-field">
              <span className="harness-field-label">{t('Persona')}</span>
              <textarea
                name={`agent-persona-${id}`}
                className="harness-textarea harness-persona-textarea"
                aria-label={t('{{name}} persona', { name: rawName })}
                rows={3}
                value={persona}
                disabled={busy}
                onChange={(event) => setPersona(event.currentTarget.value)}
              />
            </label>
          }
          dirty={dirty}
          valid={Boolean(body.trim())}
          busy={busy}
          onSave={handleSave}
          onCancel={() => handleExpandedChange(false)}
          onReset={shipped ? handleReset : undefined}
          canReset={userOverride}
          resetTitle={t('Reset to default?')}
          resetDescription={t('{{name}} returns to the built-in definition. Your edits are removed.', { name: rawName })}
          onDelete={allowDelete && !shipped ? handleDelete : undefined}
          deleteTitle={t('Delete agent?')}
          deleteDescription={t('{{name}} will be removed.', { name: rawName })}
        />
      )}
    </HarnessAccordionRow>
  );
}

function AddSubAgentModal({
  busy,
  onCreate,
  onClose,
}: {
  busy: boolean;
  onCreate: (payload: RecordValue) => Promise<boolean>;
  onClose: () => void;
}) {
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [persona, setPersona] = useState('');
  const [body, setBody] = useState('');
  const [formError, setFormError] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const disabled = busy || submitting;

  const handleSubmit = async () => {
    if (disabled) return;
    if (!name.trim()) {
      setFormError(t('Name must not be empty.'));
      return;
    }
    if (!body.trim()) {
      setFormError(t('Instructions must not be empty.'));
      return;
    }
    setFormError('');
    setSubmitting(true);
    try {
      const ok = await onCreate({
        name: name.trim(),
        description: description.trim(),
        ...(persona.trim() ? { persona: persona.trim() } : {}),
        body: body.trim(),
        kind: WORKFLOW_AGENT_KIND,
      });
      if (mountedRef.current && ok) onClose();
    } finally {
      if (mountedRef.current) setSubmitting(false);
    }
  };

  return (
    <HarnessModalDialog
      title={t('Add agent role')}
      onClose={onClose}
      onSubmit={() => void handleSubmit()}
      footer={
        <>
          <ActionButton disabled={disabled} onClick={onClose}>
            {t('Cancel')}
          </ActionButton>
          <ActionButton primary disabled={disabled || !name.trim() || !body.trim()} onClick={() => void handleSubmit()}>
            {t('Add')}
          </ActionButton>
        </>
      }
    >
      <label className="harness-field">
        <span className="harness-field-label">{t('Role name')}</span>
        <input
          type="text"
          name="new-agent-name"
          className="harness-input"
          value={name}
          maxLength={64}
          disabled={disabled}
          onChange={(event) => {
            setName(event.currentTarget.value);
            setFormError('');
          }}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('When to use')}</span>
        <input
          type="text"
          name="new-agent-description"
          className="harness-input"
          value={description}
          maxLength={160}
          disabled={disabled}
          onChange={(event) => setDescription(event.currentTarget.value)}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('Instructions')}</span>
        <textarea
          name="new-agent-body"
          className="harness-textarea"
          value={body}
          spellCheck={false}
          disabled={disabled}
          onChange={(event) => {
            setBody(event.currentTarget.value);
            setFormError('');
          }}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('Persona')}</span>
        <textarea
          name="new-agent-persona"
          className="harness-textarea harness-persona-textarea"
          rows={3}
          value={persona}
          disabled={disabled}
          onChange={(event) => setPersona(event.currentTarget.value)}
        />
      </label>
      {formError && (
        <p className="harness-field-error" role="alert">
          {formError}
        </p>
      )}
    </HarnessModalDialog>
  );
}

export function HarnessRolesPanel(context: PanelContext) {
  const controller = useHarnessController(context, { loadAgents: true });
  const [addAgentOpen, setAddAgentOpen] = useState(false);
  const [resetNonce, setResetNonce] = useState(0);

  const pickRoleFiles = useCallback(
    (ids: readonly string[]) =>
      ids.map((id) => controller.fileFor('role', id)).filter((file): file is InstructionFile => Boolean(file)),
    [controller]
  );

  const leadFiles = useMemo(() => pickRoleFiles(LEAD_ROLE_IDS), [pickRoleFiles]);
  const botRoleFiles = useMemo(() => pickRoleFiles(BOT_ROLE_IDS), [pickRoleFiles]);
  const mixyFile = controller.fileFor('role', 'mixy');
  const agentCommonFile = controller.fileFor('role', 'agent');
  const explorerFile = controller.fileFor('role', 'explorer');

  const { botAgents, builtinWorkers, exploreAgent, customWorkers } = useMemo(() => {
    const bots: RecordValue[] = [];
    const byBuiltinId = new Map<string, RecordValue>();
    const custom: RecordValue[] = [];
    let explore: RecordValue | undefined;
    for (const agent of controller.agents) {
      const id = text(agent.id);
      const lower = id.toLowerCase();
      if (!id || lower === MIXY_AGENT_ID) continue;
      if (agent.deleted === true || agent.archived === true) continue;
      if (lower === 'explore') {
        explore = agent;
      } else if (!isShippedAgent(agent) && isContactAgentId(id, agent.kind)) {
        bots.push(agent);
      } else if (isShippedAgent(agent)) {
        byBuiltinId.set(lower, agent);
      } else {
        custom.push(agent);
      }
    }
    const orderedBuiltins = BUILTIN_WORKER_ORDER.map((id) => byBuiltinId.get(id)).filter((row): row is RecordValue =>
      Boolean(row)
    );
    const knownBuiltins = new Set<string>(BUILTIN_WORKER_ORDER);
    for (const [lower, row] of byBuiltinId) {
      if (!knownBuiltins.has(lower)) orderedBuiltins.push(row);
    }
    return { botAgents: bots, builtinWorkers: orderedBuiltins, exploreAgent: explore, customWorkers: custom };
  }, [controller.agents]);

  const roleFiles = controller.filesFor('role');
  const canReset =
    roleFiles.some((file) => file.userOverride || controller.isBlockDisabled('role', file.id)) ||
    controller.meta.disabledBlocks.some((key) => key.startsWith('role/'));

  const handleResetCategory = useCallback(async () => {
    const result = await controller.resetCategory('roles');
    if (result) setResetNonce((value) => value + 1);
  }, [controller]);

  const handleCreateSubAgent = useCallback(
    async (payload: RecordValue) => {
      const created = await context.run('saveAgentDefinition', [payload]);
      if (created === undefined) return false;
      await controller.reload();
      return true;
    },
    [context, controller]
  );

  const handleToggleAgentEnabled = useCallback(
    async (id: string, enabled: boolean) => {
      const result = await context.run('setAgentRoute', [id, { disabled: !enabled }]);
      if (result !== undefined) await controller.reload();
    },
    [context, controller]
  );

  const settled = !controller.loading && !controller.loadingAgents;

  return (
    <HarnessPageShell
      category="roles"
      canReset={canReset}
      busy={controller.busy}
      onReset={handleResetCategory}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      <Group title={t('Lead')}>
        {leadFiles.map((item) => (
          <RoleInstructionRow key={`role:${item.id}:${resetNonce}`} item={item} controller={controller} />
        ))}
      </Group>

      <Group title={t('Bots')}>
        {botRoleFiles.map((item) => (
          <RoleInstructionRow key={`role:${item.id}:${resetNonce}`} item={item} controller={controller} />
        ))}
        {botAgents.map((agent) => {
          const id = text(agent.id);
          return (
            <AgentDefinitionRow
              key={`agent:${id}`}
              agent={agent}
              context={context}
              controller={controller}
              allowToggle={false}
              allowDelete={false}
            />
          );
        })}
        {settled && botRoleFiles.length === 0 && botAgents.length === 0 && <ListEmpty text={t('No bots.')} />}
      </Group>

      <Group title={t('Mixy')}>
        {mixyFile && <RoleInstructionRow key={`role:${mixyFile.id}:${resetNonce}`} item={mixyFile} controller={controller} />}
        <MixyProfileFieldRow
          title={t('Instructions')}
          name="mixy-body"
          ariaLabel={t('{{name}} instructions', { name: 'Mixy' })}
          getCapability="getLeadAgentBody"
          saveCapability="saveLeadAgentBody"
          context={context}
          controller={controller}
        />
        <MixyProfileFieldRow
          title={t('Persona')}
          name="mixy-persona"
          ariaLabel={t('{{name}} persona', { name: 'Mixy' })}
          getCapability="getLeadPersona"
          saveCapability="saveLeadPersona"
          isPersona
          context={context}
          controller={controller}
        />
      </Group>

      <Group
        title={t('Sub-agents')}
        actions={
          <HarnessAddButton
            ariaLabel={t('Add agent role')}
            disabled={controller.busy}
            onClick={() => setAddAgentOpen(true)}
          />
        }
      >
        {agentCommonFile && (
          <RoleInstructionRow key={`role:${agentCommonFile.id}:${resetNonce}`} item={agentCommonFile} controller={controller} />
        )}
        {builtinWorkers.map((agent) => {
          const id = text(agent.id);
          return (
            <AgentDefinitionRow
              key={`agent:${id}`}
              agent={agent}
              context={context}
              controller={controller}
              allowToggle
              onToggleEnabled={(agentId, enabled) => void handleToggleAgentEnabled(agentId, enabled)}
            />
          );
        })}
        {explorerFile && (
          <RoleInstructionRow
            key={`role:${explorerFile.id}:${resetNonce}`}
            item={explorerFile}
            controller={controller}
            routeDisabled={exploreAgent ? exploreAgent.disabled === true : undefined}
            canEnableRoute={exploreAgent ? canEnableAgent(exploreAgent) : undefined}
            onToggleRoute={
              exploreAgent ? (enabled) => void handleToggleAgentEnabled(text(exploreAgent.id) || 'explore', enabled) : undefined
            }
          />
        )}
        {exploreAgent && (!explorerFile || exploreAgent.userOverride === true) && (
          <AgentDefinitionRow
            key={`agent:${text(exploreAgent.id)}`}
            agent={exploreAgent}
            context={context}
            controller={controller}
            allowToggle
            onToggleEnabled={(agentId, enabled) => void handleToggleAgentEnabled(agentId, enabled)}
          />
        )}
        {customWorkers.map((agent) => {
          const id = text(agent.id);
          return (
            <AgentDefinitionRow
              key={`agent:${id}`}
              agent={agent}
              context={context}
              controller={controller}
              allowToggle
              onToggleEnabled={(agentId, enabled) => void handleToggleAgentEnabled(agentId, enabled)}
            />
          );
        })}
        {settled &&
          !agentCommonFile &&
          !explorerFile &&
          !exploreAgent &&
          builtinWorkers.length === 0 &&
          customWorkers.length === 0 && <ListEmpty text={t('No agents.')} />}
      </Group>

      {addAgentOpen && (
        <AddSubAgentModal
          busy={controller.busy}
          onCreate={handleCreateSubAgent}
          onClose={() => setAddAgentOpen(false)}
        />
      )}
    </HarnessPageShell>
  );
}
