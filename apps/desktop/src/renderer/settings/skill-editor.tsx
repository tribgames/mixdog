import { Plus, X } from 'lucide-react';
import { CapabilityIcon } from '../CapabilityIcon';
import { skillDisplayDescription } from '../skill-presentation';
import { useState, type FormEvent, type ReactNode } from 'react';
import { t } from '../i18n';
import { ErrorNotice } from '../ErrorNotice';
import { record } from '../record-utils';
import { CompactSwitch } from './capability-controls';
import type { RecordValue } from './capability-data';
import { ExtensionDetailDialog, ExtensionField, ExtensionNote } from './extension-detail';
import { ToolNameInput } from './tool-name-input';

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
    <div className="extensions-mcp-list-rows">
      {dependencies.map((entry, index) => {
        const updateRow = (patch: Partial<Dependency>) =>
          onChange(dependencies.map((row, i) => (i === index ? { ...row, ...patch } : row)));
        const updateValue = (value: string) => updateRow({ value });
        const placeholder = entry.type === 'mcp' ? 'figma' : 'office';
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: dependency rows have no id, are edited by position and never reorder.
          <div className="extensions-mcp-list-row extensions-mcp-pair-row" key={index}>
            <select
              aria-label={t('Dependency type')}
              value={entry.type}
              disabled={busy}
              onChange={(event) => updateRow({ type: event.target.value })}
            >
              <option value="tool">{t('Tool')}</option>
              <option value="mcp">{t('MCP server')}</option>
              {!['tool', 'mcp'].includes(entry.type) && <option value={entry.type}>{entry.type}</option>}
            </select>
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
              <input
                aria-label={t('Required tool')}
                value={entry.value}
                disabled={busy}
                spellCheck={false}
                placeholder={placeholder}
                onChange={(event) => updateValue(event.target.value)}
              />
            )}
            <button
              type="button"
              aria-label={t('Remove')}
              disabled={busy}
              onClick={() => onChange(dependencies.filter((_, i) => i !== index))}
            >
              <X size={14} aria-hidden="true" />
            </button>
          </div>
        );
      })}
    </div>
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
    <ExtensionDetailDialog
      width="editor"
      className="extensions-skill-dialog"
      titleId="extensions-skill-dialog-title"
      icon={<CapabilityIcon name={name} />}
      title={editing ? name : t('Add skill')}
      onClose={onClose}
      headerControl={
        editing && onToggle ? (
          <CompactSwitch
            label={`${name} · ${t('Enabled')}`}
            checked={!disabled}
            optimistic={false}
            disabled={busy}
            onChange={() => onToggle()}
          />
        ) : null
      }
      onSubmit={(event: FormEvent<HTMLFormElement>) => {
        event.preventDefault();
        const built = buildSkillPayload(new FormData(event.currentTarget), {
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
      footer={
        <>
          {notice}
          {formError && <ErrorNotice summary={formError} />}
          <button type="button" className="secondary" disabled={busy} onClick={onClose}>
            {t(readOnly ? 'Close' : 'Cancel')}
          </button>
          <button type="submit" disabled={busy || (readOnly && dependencyChange === 'none')}>
            {t('Save')}
          </button>
        </>
      }
    >
      {editing ? scopeField : null}
      {editing && onUserOnly ? (
        <ExtensionField
          className="extensions-user-only-field"
          label={t('Only when I ask')}
          note={t('Hidden from the model; loads only when you pick it with /skills or $name.')}
        >
          <input
            type="checkbox"
            className="settings-check"
            checked={userOnly}
            disabled={busy}
            onChange={(event) => onUserOnly(event.currentTarget.checked)}
          />
        </ExtensionField>
      ) : null}
      <ExtensionField label={t('Name')} note={t('Shown in skill lists and menus.')}>
        <input
          name="skill-name"
          defaultValue={name}
          required
          // biome-ignore lint/a11y/noAutofocus: the dialog's first field takes focus when creating.
          autoFocus={!editing}
          disabled={busy || readOnly}
          maxLength={64}
          pattern="[a-z0-9]+(?:-[a-z0-9]+)*"
        />
      </ExtensionField>
      <ExtensionField
        label={t('Description')}
        note={t('One sentence on what this skill does. Shown in the skill list.')}
      >
        <input
          name="skill-description"
          defaultValue={readOnly ? skillDisplayDescription(skill || {}) : String(skill?.description || '')}
          required
          disabled={busy || readOnly}
          maxLength={1024}
        />
      </ExtensionField>
      <ExtensionField
        className="workflows-md-field extensions-trigger-field"
        label={t('Trigger')}
        note={t('Phrases and situations that should call this skill, and what it should leave to others.')}
      >
        <textarea
          name="skill-trigger"
          defaultValue={String(skill?.whenToUse || '')}
          disabled={busy || readOnly}
          maxLength={1024}
        />
      </ExtensionField>
      <ExtensionField
        label={t('Required tools')}
        note={t('Load these tool schemas with this skill. Permissions and enabled settings stay unchanged.')}
      >
        <DependencyRows
          dependencies={dependencies}
          busy={busy}
          toolOptions={toolOptions}
          onChange={changeDependencies}
        />
        <button
          type="button"
          className="extensions-mcp-list-add"
          disabled={busy || dependencies.length >= 128}
          onClick={() => changeDependencies([...dependencies, { type: 'tool', value: '' }])}
        >
          <Plus aria-hidden="true" size={16} />
          {t('Add')}
        </button>
        {editing && (
          <button
            type="button"
            className="extensions-mcp-list-add"
            disabled={busy}
            onClick={() => {
              setDependencies(dependenciesOf(skill?.declaredToolDependencies));
              setDependencyChange('restore');
            }}
          >
            {t('Restore declared tools')}
          </button>
        )}
        <ExtensionNote>{t('Tool links are saved locally without changing the imported skill.')}</ExtensionNote>
        <ErrorNotice errors={Array.isArray(skill?.dependencyIssues) ? skill.dependencyIssues.map(String) : []} />
      </ExtensionField>
      <ExtensionField
        className="workflows-md-field extensions-instructions-field"
        label={t('Instructions')}
        note={t('Instructions that define how this skill works.')}
      >
        <textarea
          name="skill-instructions"
          defaultValue={instructions || (editing ? '' : '# Instructions\n\nDescribe how to use this skill.')}
          required
          spellCheck={false}
          disabled={busy || readOnly}
        />
      </ExtensionField>
    </ExtensionDetailDialog>
  );
}
