import { useEffect, useState } from 'react';

import type { DesktopApi, DesktopCapability, DesktopModelOption } from '../shared/contract';
import { AgentInstructionEditors } from './agent-instruction-editors';
import type { ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { RouteChainEditor, routeChainComplete } from './RouteChainEditor';
import { record } from './record-utils';
import type { RecordValue } from './desktop-types';
import { Checkbox } from './ui/checkbox';
import { Dialog } from './ui/dialog';
import { TextArea, TextField } from './ui/fields';
import { Group, Row } from './ui/group';
import { Button } from './ui/primitives';
import { Switch } from './ui/switch';

// Popup editors for the Projects panel's Workflow tab (WorkflowsView): the
// workflow pack, agent definition, and built-in route dialogs. They portal
// to document.body, so the hosting section closes them when it deactivates.

export type RouteEditorTarget = {
  id: string;
  label: string;
  route: RecordValue;
  /** 'setModelRoute' is the Main route's desktop API setter, not a capability. */
  capability: Extract<DesktopCapability, 'setWebSearchRoute' | 'setAgentRoute'> | 'setModelRoute';
  modelKind: 'webSearch' | 'agent' | 'main';
  description?: string;
  disabled?: boolean;
  readOnlyDefinition: boolean;
  /** A built-in agent's own instruction files (`role` items): its AGENT.md and PERSONA.md. */
  instructions?: { agent: string; persona: string };
};

/** An edited instruction file: the text in the editor, the file as it was loaded, and how the dialog takes the
 *  file a write returns (its new revision is the base of a retry). */
export type InstructionEdit = { body: string; loaded: RecordValue; adopt(file: RecordValue): void };

function useBuiltinInstructions(
  api: Partial<Pick<DesktopApi, 'invokeCapability'>> | undefined,
  ids: RouteEditorTarget['instructions']
) {
  const [files, setFiles] = useState<{ agent: RecordValue; persona: RecordValue } | null>(null);
  const [error, setError] = useState<ScreenNotice>('');
  const [body, setBody] = useState('');
  const [persona, setPersona] = useState('');
  const agentId = ids?.agent;
  const personaId = ids?.persona;
  useEffect(() => {
    if (!agentId || !personaId || !api?.invokeCapability) return;
    let live = true;
    const read = (id: string) =>
      Promise.resolve(
        api.invokeCapability?.<RecordValue>({ capability: 'getInstructionFile', args: ['role', id] })
      ).then((result) => record(result?.value));
    Promise.all([read(agentId), read(personaId)])
      .then(([agent, personaFile]) => {
        if (!live) return;
        setFiles({ agent, persona: personaFile });
        setBody(String(agent.body ?? ''));
        setPersona(String(personaFile.body ?? ''));
      })
      .catch((reason: unknown) => {
        if (live) setError({ error: reason });
      });
    return () => {
      live = false;
    };
  }, [api, agentId, personaId]);
  return {
    files,
    error,
    body,
    persona,
    setBody,
    setPersona,
    restoreDefaults() {
      if (!files) return;
      setBody(String(files.agent.defaultBody ?? ''));
      setPersona(String(files.persona.defaultBody ?? ''));
    },
    edits(): InstructionEdit[] {
      return files
        ? [
            { body, loaded: files.agent, adopt: (agent) => setFiles((current) => current && { ...current, agent }) },
            {
              body: persona,
              loaded: files.persona,
              adopt: (personaFile) => setFiles((current) => current && { ...current, persona: personaFile }),
            },
          ]
        : [];
    },
  };
}

const NEW_WORKFLOW_BODY = [
  '# New Workflow',
  '',
  'Describe how the Lead runs this workflow: how the work is approved,',
  'what each phase must deliver, and how results are reviewed and verified.',
].join('\n');

/** The AGENT.md an empty "일하는 방식" saves as: the name as its heading, what
 *  it does, then conversational conduct (the agent talks with the user; it is
 *  not a worker filing reports). The name is required, so the body is never empty. */
export function agentBodyFromBrief(name: string, description: string): string {
  const role = description.trim();
  return [
    `# ${name.trim()}`,
    role,
    [
      `- ${role ? 'Help the user with this role' : 'Help the user'} in a natural, friendly conversation, in the language they write in.`,
      '- Ask a short question when a request is unclear, and say plainly when something is outside what you do.',
      '- Keep replies as short or as detailed as the moment needs.',
    ].join('\n'),
  ]
    .filter(Boolean)
    .join('\n\n');
}

// Workflow instructions are independent of orchestration and global agents.
export function WorkflowEditorDialog({
  pack,
  deletable,
  busy,
  error = '',
  onCancel,
  onSave,
  onDelete,
  armDelete = false,
}: {
  pack: RecordValue | null;
  deletable: boolean;
  busy: boolean;
  error?: ScreenNotice;
  onCancel(): void;
  onSave(payload: RecordValue): void;
  onDelete(): void;
  armDelete?: boolean;
}) {
  const editing = Boolean(pack);
  const name = String(pack?.name || '');
  // A saved copy of a shipped pack: deleting it brings the shipped version back.
  const overridesBuiltIn = pack?.overridesBuiltIn === true;
  const [formError, setFormError] = useState('');
  return (
    <Dialog
      size="middle"
      title={editing ? t('Edit workflow') : t('Create workflow')}
      closeLabel={t('Close workflow editor')}
      onClose={onCancel}
      onSubmit={(form) => {
        const data = new FormData(form);
        const text = (field: string) => String(data.get(field) || '').trim();
        const body = text('workflow-body');
        if (!body) {
          setFormError(t('WORKFLOW.md must not be empty.'));
          return;
        }
        setFormError('');
        onSave({
          ...(editing ? { id: String(pack?.id || '') } : {}),
          name: text('workflow-name'),
          description: text('workflow-description'),
          body,
        });
      }}
      main={{ label: t('Save'), disabled: busy }}
      del={
        deletable
          ? {
              title: overridesBuiltIn ? t('Reset to default?') : t('Delete this workflow?'),
              text: overridesBuiltIn
                ? t('This text returns to the built-in default. Your edits are removed.')
                : t('"{{name}}" is deleted from this PC. This cannot be undone.', { name }),
              onDelete,
              disabled: busy,
              asking: armDelete,
            }
          : undefined
      }
      error={formError || error}
    >
      <Group>
        <Row title={t('Name')}>
          <TextField
            name="workflow-name"
            defaultValue={name}
            placeholder={t('Workflow name')}
            required
            disabled={busy}
            maxLength={64}
          />
        </Row>
        <Row title={t('Description')} layout="wide">
          <TextField
            name="workflow-description"
            defaultValue={String(pack?.description || '')}
            placeholder={t('What this workflow does')}
            disabled={busy}
            maxLength={160}
          />
        </Row>
      </Group>
      <Group title="WORKFLOW.md">
        <Row title="WORKFLOW.md" titleHidden layout="wide">
          <TextArea
            name="workflow-body"
            defaultValue={String(pack?.body || (editing ? '' : NEW_WORKFLOW_BODY))}
            mono
            rows={12}
            required
            spellCheck={false}
            disabled={busy}
          />
        </Row>
      </Group>
    </Dialog>
  );
}

// Agent editor dialog: custom agents are created from name, model, and
// AGENT.md; the runtime derives the internal ID. Editing keeps the existing ID.
export function AgentEditorDialog({
  agent,
  deletable,
  models,
  providerNames,
  busy,
  error = '',
  onCancel,
  onSave,
  onToggle,
  onDelete,
  armDelete = false,
}: {
  agent: RecordValue | null;
  deletable: boolean;
  models: DesktopModelOption[];
  providerNames?: Record<string, string>;
  busy: boolean;
  error?: ScreenNotice;
  onCancel(): void;
  onSave(payload: RecordValue): void;
  onToggle?(enabled: boolean, route: RecordValue): void;
  onDelete(): void;
  armDelete?: boolean;
}) {
  const editing = Boolean(agent);
  const name = String(agent?.name || '');
  const [route, setRoute] = useState<RecordValue>(() => record(agent?.route));
  const [enabled, setEnabled] = useState(() => record(agent).disabled !== true);
  const [body, setBody] = useState(() => String(agent?.body || ''));
  const [persona, setPersona] = useState(() => String(agent?.persona || ''));
  const [noFileEdits, setNoFileEdits] = useState(() => record(agent).noFileEdits === true);
  // An agent is either off or pinned to a model: switching it on waits for
  // one, and an on agent with an empty model cannot be saved.
  const needsModel = enabled && !routeChainComplete(route);
  return (
    <Dialog
      size="middle"
      title={editing ? t('Edit agent') : t('Create agent')}
      closeLabel={t('Close agent editor')}
      onClose={onCancel}
      onSubmit={(form) => {
        const data = new FormData(form);
        const text = (field: string) => String(data.get(field) || '').trim();
        const picked = route.provider && route.model ? route : null;
        let routeField: { route?: object } = {};
        if (!enabled) routeField = { route: { ...(picked || {}), disabled: true } };
        else if (picked) routeField = { route: picked };
        onSave({
          ...(editing ? { id: String(agent?.id || '') } : {}),
          name: text('agent-name'),
          description: text('agent-description'),
          ...routeField,
          noFileEdits,
          persona: persona.trim(),
          body: body.trim() || agentBodyFromBrief(text('agent-name'), text('agent-description')),
        });
      }}
      main={{ label: t('Save'), disabled: busy || needsModel }}
      del={
        deletable
          ? {
              title: t('Delete agent?'),
              text: t('"{{name}}" is deleted from this PC. This cannot be undone.', { name }),
              onDelete,
              disabled: busy,
              asking: armDelete,
            }
          : undefined
      }
      error={error}
    >
      <Group>
        <Row title={t('Name')}>
          <TextField
            name="agent-name"
            defaultValue={name}
            placeholder={t('Agent name')}
            required
            disabled={busy}
            maxLength={64}
          />
        </Row>
        <Row title={t('Use')} layout="auto">
          <Switch
            checked={enabled}
            disabled={busy}
            onChange={(next) => {
              setEnabled(next);
              if (editing && (!next || (route.provider && route.model))) onToggle?.(next, route);
            }}
          />
        </Row>
        <Row title={t('Read-only')} layout="auto">
          <Checkbox name="agent-no-file-edits" checked={noFileEdits} disabled={busy} onChange={setNoFileEdits} />
        </Row>
        <Row title={t('When to use')} layout="wide">
          <TextField
            name="agent-description"
            defaultValue={String(agent?.description || '')}
            placeholder={t('When to use this')}
            disabled={busy}
          />
        </Row>
        <RouteChainEditor
          label={t('Agent model')}
          route={route}
          models={models}
          providerNames={providerNames}
          disabled={busy}
          composerParity
          accountPin
          onChange={setRoute}
        />
      </Group>
      <Group title={t('Personality and how it works')}>
        <AgentInstructionEditors
          persona={persona}
          body={body}
          disabled={busy}
          onPersona={setPersona}
          onBody={setBody}
        />
      </Group>
    </Dialog>
  );
}

export function RouteEditorDialog({
  target,
  api,
  models,
  providerNames,
  busy,
  error = '',
  onCancel,
  onSave,
  onToggle,
}: {
  target: RouteEditorTarget;
  api?: Partial<Pick<DesktopApi, 'invokeCapability'>>;
  models: DesktopModelOption[];
  providerNames?: Record<string, string>;
  busy: boolean;
  error?: ScreenNotice;
  onCancel(): void;
  onSave(route: RecordValue, instructions: InstructionEdit[]): void;
  onToggle?(enabled: boolean, route: RecordValue): void;
}) {
  const [route, setRoute] = useState<RecordValue>(() => target.route);
  const [enabled, setEnabled] = useState(() => target.disabled !== true);
  const instructions = useBuiltinInstructions(api, target.instructions);
  // Save waits for the files only while they load; a failed read leaves the route editable.
  const instructionsPending = Boolean(target.instructions) && !instructions.files && !instructions.error;
  const usageEditable = target.modelKind === 'agent';
  const routeSet = routeChainComplete(route);
  // Same rule as the agent editor: on means a model, so an empty one blocks
  // both the switch-on write and Save.
  const needsModel = (!usageEditable || enabled) && !routeSet;
  return (
    <Dialog
      size={target.instructions ? 'middle' : 'small'}
      title={t('Edit {{name}}', { name: target.label })}
      closeLabel={t('Close route editor')}
      onClose={onCancel}
      onSubmit={() => onSave(usageEditable && !enabled ? { disabled: true } : route, instructions.edits())}
      main={{ label: t('Save'), disabled: busy || needsModel || instructionsPending }}
      left={
        instructions.files && (
          <Button variant="quiet" disabled={busy} onClick={instructions.restoreDefaults}>
            {t('Reset to default')}
          </Button>
        )
      }
      error={error || instructions.error}
    >
      <Group>
        {usageEditable && (
          <Row title={t('Use')} layout="auto">
            <Switch
              checked={enabled}
              disabled={busy}
              onChange={(next) => {
                setEnabled(next);
                if (!next || routeSet) onToggle?.(next, route);
              }}
            />
          </Row>
        )}
        {/* A built-in definition is read, not edited. Lead runs every conversation, so it has no "when"; it says what it
            does. */}
        {target.readOnlyDefinition && target.description && (
          <Row
            title={target.modelKind === 'main' ? t('What it does') : t('When to use')}
            description={target.description}
            layout="wide"
          />
        )}
        <RouteChainEditor
          label={t('{{name}} model', { name: target.label })}
          route={route}
          models={models}
          providerNames={providerNames}
          disabled={busy}
          composerParity={target.modelKind !== 'webSearch'}
          ignoreSavedEffort={target.modelKind === 'webSearch'}
          accountPin={target.modelKind !== 'webSearch'}
          onChange={(picked) => {
            setRoute(picked);
            // An agent left off for want of a model is switched on by picking one.
            if (usageEditable && !enabled && !routeChainComplete(target.route) && routeChainComplete(picked))
              setEnabled(true);
          }}
        />
      </Group>
      {instructions.files && (
        <Group title={t('Personality and how it works')}>
          <AgentInstructionEditors
            persona={instructions.persona}
            body={instructions.body}
            disabled={busy}
            bodyPlaceholder={t('Write how it works. Left empty, it works the default way.')}
            onPersona={instructions.setPersona}
            onBody={instructions.setBody}
          />
        </Group>
      )}
    </Dialog>
  );
}
