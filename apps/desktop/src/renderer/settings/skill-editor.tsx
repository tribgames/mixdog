import { CapabilityIcon } from '../CapabilityIcon';
import { skillDisplayDescription } from '../skill-presentation';
import { useState, type ReactNode } from 'react';
import { t } from '../i18n';
import { ErrorNotice } from '../ErrorNotice';
import { record } from '../record-utils';
import type { RecordValue } from './capability-data';
import { ToolNameInput } from './tool-name-input';
import { Dialog } from '../ui/dialog';
import { Entries, Entry } from '../ui/entries';
import { TextArea, TextField } from '../ui/fields';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { Select } from '../ui/select';
import { Switch } from '../ui/switch';

type Dependency = { type: string; value: string; [key: string]: unknown };
const dependenciesOf = (value: unknown): Dependency[] =>
  Array.isArray(value)
    ? value.map(record).map((entry) => ({ ...entry, type: String(entry.type || ''), value: String(entry.value || '') }))
    : [];

function DependencyRows({
  dependencies,
  busy,
  toolOptions,
  onChange,
}: {
  dependencies: Dependency[];
  busy: boolean;
  toolOptions: { value: string; description: string }[];
  onChange(next: Dependency[]): void;
}) {
  return (
    <Entries
      addLabel={t('Add')}
      disabled={busy || dependencies.length >= 128}
      onAdd={() => onChange([...dependencies, { type: 'tool', value: '' }])}
    >
      {dependencies.map((entry, index) => {
        const updateRow = (patch: Partial<Dependency>) =>
          onChange(dependencies.map((row, i) => (i === index ? { ...row, ...patch } : row)));
        const updateValue = (value: string) => updateRow({ value });
        return (
          <Entry
            // biome-ignore lint/suspicious/noArrayIndexKey: dependency rows have no id, are edited by position and never reorder.
            key={index}
            removeLabel={t('Remove')}
            disabled={busy}
            onRemove={() => onChange(dependencies.filter((_, i) => i !== index))}
          >
            <Select
              label={t('Dependency type')}
              width={140}
              value={entry.type}
              disabled={busy}
              options={[
                { value: 'tool', label: t('Tool') },
                { value: 'mcp', label: t('MCP server') },
                ...(['tool', 'mcp'].includes(entry.type) ? [] : [{ value: entry.type, label: entry.type }]),
              ]}
              onChange={(type) => updateRow({ type })}
            />
            {entry.type === 'tool' ? (
              <ToolNameInput
                ariaLabel={t('Required tool')}
                value={entry.value}
                disabled={busy}
                options={toolOptions}
                placeholder="office"
                onChange={updateValue}
              />
            ) : (
              <TextField
                label={t('Required tool')}
                value={entry.value}
                disabled={busy}
                spellCheck={false}
                placeholder={entry.type === 'mcp' ? 'figma' : 'office'}
                onChange={updateValue}
              />
            )}
          </Entry>
        );
      })}
    </Entries>
  );
}

/** The save payload of the skill form; null when a read-only skill has no tool-link change to save. */
function buildSkillPayload(
  data: FormData,
  input: {
    editing: boolean;
    readOnly: boolean;
    /** The open row's key (`<sourceKey>:<name>`): saves go to that source's skill. */
    original: string;
    dependencies: Dependency[];
    dependencyChange: 'none' | 'override' | 'restore';
  }
): { payload: RecordValue } | { error: string } | null {
  const { editing, readOnly, original, dependencies, dependencyChange } = input;
  const trimmedDependencies = dependencies
    .filter((entry) => entry.value.trim())
    .map((entry) => ({ ...entry, value: entry.value.trim() }));
  let dependencyPayload: { toolDependencies?: typeof trimmedDependencies | null } = {};
  if (dependencyChange === 'restore') dependencyPayload = { toolDependencies: null };
  else if (dependencyChange !== 'none') dependencyPayload = { toolDependencies: trimmedDependencies };
  if (readOnly) {
    return dependencyChange === 'none'
      ? null
      : { payload: { originalName: original, dependenciesOnly: true, ...dependencyPayload } };
  }
  const body = String(data.get('skill-instructions') || '').trim();
  if (!body) return { error: t('SKILL.md instructions must not be empty.') };
  return {
    payload: {
      ...(editing ? { originalName: original } : {}),
      name: String(data.get('skill-name') || '').trim(),
      description: String(data.get('skill-description') || '').trim(),
      whenToUse: String(data.get('skill-trigger') || '').trim(),
      instructions: body,
      ...dependencyPayload,
    },
  };
}

export function SkillEditorDialog({
  skill,
  instructions,
  disabled,
  busy,
  readOnly = false,
  notice,
  scopeField,
  tools = [],
  userOnly = false,
  onClose,
  onSave,
  onToggle,
  onUserOnly,
}: {
  skill: RecordValue | null;
  instructions: string;
  disabled: boolean;
  busy: boolean;
  readOnly?: boolean;
  /** What the footer tells about the open skill. */
  notice?: ReactNode;
  scopeField?: ReactNode;
  tools?: RecordValue[];
  /** The skill stays out of the model's list and runs only when the user invokes it. */
  userOnly?: boolean;
  onClose(): void;
  onSave(payload: RecordValue): void;
  onToggle?(): void;
  onUserOnly?(value: boolean): void;
}) {
  const editing = Boolean(skill);
  const name = String(skill?.name || '');
  const [formError, setFormError] = useState('');
  const [dependencies, setDependencies] = useState(() => dependenciesOf(skill?.toolDependencies));
  const [dependencyChange, setDependencyChange] = useState<'none' | 'override' | 'restore'>('none');
  const changeDependencies = (next: Dependency[]) => {
    setDependencies(next);
    setDependencyChange('override');
  };
  const toolOptions = tools.map((tool) => ({
    value: String(tool.name),
    description: String(tool.description || ''),
  }));
  return (
    <Dialog
      size="middle"
      data-extension-dialog="skill"
      icon={<CapabilityIcon name={name} />}
      title={editing ? name : t('Add skill')}
      onClose={onClose}
      tools={
        editing &&
        onToggle && (
          <Switch
            label={`${name} · ${t('Enabled')}`}
            checked={!disabled}
            optimistic={false}
            disabled={busy}
            onChange={() => onToggle()}
          />
        )
      }
      onSubmit={(form) => {
        const built = buildSkillPayload(new FormData(form), {
          editing,
          readOnly,
          original: String(skill?.key || ''),
          dependencies,
          dependencyChange,
        });
        if (!built) return;
        if ('error' in built) {
          setFormError(built.error);
          return;
        }
        setFormError('');
        onSave(built.payload);
      }}
      notice={notice}
      error={formError}
      cancel={t(readOnly ? 'Close' : 'Cancel')}
      main={{ label: t('Save'), disabled: busy || (readOnly && dependencyChange === 'none') }}
    >
      {editing && (scopeField || onUserOnly) && (
        <Group>
          {scopeField}
          {onUserOnly && (
            <Row
              title={t('Only when I ask')}
              description={t('Hidden from the model; loads only when you pick it with /skills or $name.')}
              layout="auto"
            >
              <Switch checked={userOnly} optimistic={false} disabled={busy} onChange={onUserOnly} />
            </Row>
          )}
        </Group>
      )}
      <Group>
        <Row title={t('Name')} layout="wide">
          <TextField
            name="skill-name"
            defaultValue={name}
            required
            disabled={busy || readOnly}
            maxLength={64}
            pattern="[a-z0-9]+(?:-[a-z0-9]+)*"
          />
        </Row>
        <Row title={t('Description')} description={t('Say what it does in one sentence.')} layout="wide">
          <TextField
            name="skill-description"
            defaultValue={readOnly ? skillDisplayDescription(skill || {}) : String(skill?.description || '')}
            required
            disabled={busy || readOnly}
            maxLength={1024}
          />
        </Row>
        <Row
          title={t('Trigger')}
          description={t('Phrases and situations that should call this skill, and what it should leave to others.')}
          layout="wide"
        >
          <TextArea
            name="skill-trigger"
            defaultValue={String(skill?.whenToUse || '')}
            disabled={busy || readOnly}
            maxLength={1024}
          />
        </Row>
        <Row
          title={t('Required tools')}
          description={
            <>
              {t('Load these tool schemas with this skill. Permissions and enabled settings stay unchanged.')}{' '}
              {t('Tool links are saved locally without changing the imported skill.')}
            </>
          }
          layout="wide"
          side={
            editing && (
              <Button
                variant="quiet"
                size="sm"
                disabled={busy}
                onClick={() => {
                  setDependencies(dependenciesOf(skill?.declaredToolDependencies));
                  setDependencyChange('restore');
                }}
              >
                {t('Restore declared tools')}
              </Button>
            )
          }
        >
          <DependencyRows
            dependencies={dependencies}
            busy={busy}
            toolOptions={toolOptions}
            onChange={changeDependencies}
          />
          <ErrorNotice errors={Array.isArray(skill?.dependencyIssues) ? skill.dependencyIssues.map(String) : []} />
        </Row>
        <Row title={t('Instructions')} layout="wide">
          <TextArea
            name="skill-instructions"
            mono
            rows={16}
            defaultValue={instructions || (editing ? '' : '# Instructions\n\nDescribe how to use this skill.')}
            required
            spellCheck={false}
            disabled={busy || readOnly}
          />
        </Row>
      </Group>
    </Dialog>
  );
}
