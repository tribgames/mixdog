import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import type { DesktopProjectSummary } from '../../shared/contract';
import { ErrorNotice } from '../ErrorNotice';
import { OpenSelect } from '../OpenSelect';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { record } from '../record-utils';
import { announceSetupChange, subscribeSetupChanges } from '../setup-change-refresh';
import { subscribeWorkflowOptions } from '../workflow-options-cache';
import { ActionButton, Group, ListEmpty, SelectRow } from './capability-controls';
import { type PanelContext, type RecordValue, sectionError, text } from './capability-data';
import {
  HarnessAccordionRow,
  HarnessAddButton,
  HarnessMarkdownEditor,
  HarnessModalDialog,
  HarnessPageShell,
} from './harness-shared';
import { type HarnessController, useHarnessController } from './harness-state';
import { COMMON_PROJECT_INSTRUCTION_ID, type InstructionFile, toHarnessSlug } from './harness-types';
import { InstructionBadges } from './instruction-editor';
import './harness-panels-flow-roles.css';

const INSTRUCTION_FILE_MODES = ['all', 'agents', 'claude', 'off'] as const;
const WORKFLOW_RADIO_GROUP = 'harness-workflow';

// InstructionBadges narrows group to legacy tabs; it only reads modified and problem.
function toBadgeFile(file: InstructionFile) {
  return { ...file, group: 'delegation' as const };
}

function projectDraftBase(file: InstructionFile) {
  return {
    label: file.label,
    path: file.path ?? '',
    body: file.body,
    revision: file.revision,
  };
}

function ProjectInstructionRow({
  item,
  controller,
}: {
  item: InstructionFile;
  controller: HarnessController;
}) {
  const isCommon = item.id === COMMON_PROJECT_INSTRUCTION_ID;
  const title = isCommon ? t('Common instructions') : item.label || item.id;
  const disabled = controller.isBlockDisabled('project', item.id);

  const [expanded, setExpanded] = useState(false);
  const [label, setLabel] = useState(item.label);
  const [projectPath, setProjectPath] = useState(item.path ?? '');
  const [body, setBody] = useState(item.body);
  const [base, setBase] = useState(() => projectDraftBase(item));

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
    setLabel(next.label);
    setProjectPath(next.path ?? '');
    setBody(next.body);
    setBase(projectDraftBase(next));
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
    const nextPath = item.path ?? '';
    if (
      item.revision === base.revision &&
      item.body === base.body &&
      item.label === base.label &&
      nextPath === base.path
    ) {
      return;
    }
    const isDirty = isCommon
      ? body.trim() !== base.body.trim()
      : body.trim() !== base.body.trim() ||
        label.trim() !== base.label.trim() ||
        projectPath.trim() !== base.path.trim();
    if (!expanded || !isDirty) adopt(item);
  }, [adopt, base.body, base.label, base.path, base.revision, body, expanded, isCommon, item, label, projectPath]);
  const handleExpandedChange = (next: boolean) => {
    syncAfterRef.current = null;
    if (next) adopt(itemRef.current);
    setExpanded(next);
  };

  const handleSave = async () => {
    const before = itemRef.current;
    const expectedRevision = base.revision || undefined;
    const outcome = await controller.saveProjectInstruction(
      isCommon
        ? { id: COMMON_PROJECT_INSTRUCTION_ID, body, expectedRevision }
        : {
            id: item.id,
            label: label.trim(),
            projectPath: projectPath.trim(),
            body,
            expectedRevision,
          }
    );
    if (!mountedRef.current) return;
    if (outcome.ok && outcome.value) {
      syncAfterRef.current = null;
      adopt(outcome.value);
    } else if (!outcome.ok && outcome.conflict) {
      syncWithLatest(before);
    }
  };

  const handleDelete = async () => {
    const before = itemRef.current;
    const outcome = await controller.deleteProjectInstruction(item.id, base.revision || undefined);
    if (!mountedRef.current) return;
    if (outcome.ok) {
      if (isCommon) syncWithLatest(before);
      else setExpanded(false);
    } else if (outcome.conflict) {
      syncWithLatest(before);
    }
  };

  const dirty = isCommon
    ? body.trim() !== base.body.trim()
    : body.trim() !== base.body.trim() ||
      label.trim() !== base.label.trim() ||
      projectPath.trim() !== base.path.trim();

  const header = isCommon ? undefined : (
    <div className="harness-inline-fields">
      <label className="harness-field">
        <span className="harness-field-label">{t('Label')}</span>
        <input
          type="text"
          name={`project-label-${item.id}`}
          className="harness-input"
          value={label}
          disabled={controller.busy}
          onChange={(event) => setLabel(event.currentTarget.value)}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('Project path')}</span>
        <input
          type="text"
          name={`project-path-${item.id}`}
          className="harness-input"
          value={projectPath}
          disabled={controller.busy}
          onChange={(event) => setProjectPath(event.currentTarget.value)}
        />
      </label>
    </div>
  );

  return (
    <HarnessAccordionRow
      title={title}
      badges={<InstructionBadges file={toBadgeFile(item)} />}
      disabled={disabled}
      expanded={expanded}
      onExpandedChange={handleExpandedChange}
      toggle={{
        checked: !disabled,
        disabled: controller.busy,
        optimistic: false,
        onChange: (enabled) => void controller.toggleBlock('project', item.id, enabled),
      }}
    >
      <HarnessMarkdownEditor
        name={`project-body-${item.id}`}
        ariaLabel={t('{{name}} instructions', { name: title })}
        header={header}
        value={body}
        onChange={setBody}
        dirty={dirty}
        valid={Boolean(body.trim())}
        busy={controller.busy}
        onSave={handleSave}
        onCancel={() => {
          syncAfterRef.current = null;
          setExpanded(false);
        }}
        onReset={isCommon ? handleDelete : undefined}
        canReset={isCommon ? item.userOverride : undefined}
        resetTitle={isCommon ? t('Reset to default?') : undefined}
        resetDescription={
          isCommon ? t('Common project instructions will be cleared for all coding sessions.') : undefined
        }
        onDelete={isCommon ? undefined : handleDelete}
        deleteTitle={t('Delete project instruction?')}
        deleteDescription={t('{{name}} instructions will be permanently removed.', { name: title })}
      />
    </HarnessAccordionRow>
  );
}

function AddProjectInstructionModal({
  projects,
  existingIds,
  busy,
  onSave,
  onClose,
}: {
  projects: readonly DesktopProjectSummary[];
  existingIds: ReadonlySet<string>;
  busy: boolean;
  onSave: HarnessController['saveProjectInstruction'];
  onClose: () => void;
}) {
  const [selectedSlug, setSelectedSlug] = useState('');
  const [label, setLabel] = useState('');
  const [id, setId] = useState('');
  const [idTouched, setIdTouched] = useState(false);
  const [projectPath, setProjectPath] = useState('');
  const [body, setBody] = useState('');
  const [formError, setFormError] = useState('');
  const [conflictSlug, setConflictSlug] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const availableProjects = useMemo(() => {
    const seen = new Set<string>([COMMON_PROJECT_INSTRUCTION_ID, ...existingIds]);
    const list: Array<{ slug: string; project: DesktopProjectSummary }> = [];
    for (const project of projects) {
      const slug = toHarnessSlug(project.name);
      if (!slug || seen.has(slug)) continue;
      seen.add(slug);
      list.push({ slug, project });
    }
    return list;
  }, [existingIds, projects]);

  const projectOptions = useMemo(
    () => [
      { value: '', label: t('None') },
      ...availableProjects.map(({ slug, project }) => ({
        value: slug,
        label: project.alias || project.name,
      })),
    ],
    [availableProjects]
  );

  const slug = toHarnessSlug(id);
  const duplicate = Boolean(slug) && (slug === COMMON_PROJECT_INSTRUCTION_ID || existingIds.has(slug));
  const duplicateError =
    slug === COMMON_PROJECT_INSTRUCTION_ID
      ? t('This ID is reserved.')
      : existingIds.has(slug)
        ? t('An instruction with this ID already exists.')
        : '';
  const visibleError =
    formError ||
    (duplicate ? duplicateError : '') ||
    (slug && slug === conflictSlug ? t('An instruction with this ID already exists.') : '');
  const selectedProjectValue = availableProjects.some((entry) => entry.slug === selectedSlug) ? selectedSlug : '';
  const disabled = busy || submitting;

  const handleSelectProject = (value: string) => {
    setSelectedSlug(value);
    setFormError('');
    if (!value) return;
    const match = availableProjects.find((entry) => entry.slug === value);
    if (!match) return;
    setLabel(match.project.alias || match.project.name);
    setId(match.slug);
    setIdTouched(true);
    setProjectPath(match.project.path);
  };

  const handleSubmit = async () => {
    if (disabled) return;
    if (!slug) {
      setFormError(t('Enter a valid ID.'));
      return;
    }
    if (slug === COMMON_PROJECT_INSTRUCTION_ID) {
      setFormError(t('This ID is reserved.'));
      return;
    }
    if (existingIds.has(slug)) {
      setFormError(t('An instruction with this ID already exists.'));
      return;
    }
    if (!body.trim()) {
      setFormError(t('Instructions must not be empty.'));
      return;
    }
    setFormError('');
    setConflictSlug('');
    setSubmitting(true);
    try {
      const outcome = await onSave({
        id: slug,
        label: label.trim() || slug,
        ...(projectPath.trim() ? { projectPath: projectPath.trim() } : {}),
        body,
        expectedRevision: '',
      });
      if (!mountedRef.current) return;
      if (outcome.ok) onClose();
      else if (outcome.conflict) setConflictSlug(slug);
    } finally {
      if (mountedRef.current) setSubmitting(false);
    }
  };

  return (
    <HarnessModalDialog
      title={t('Add project instruction')}
      onClose={onClose}
      onSubmit={() => void handleSubmit()}
      footer={
        <>
          <ActionButton disabled={disabled} onClick={onClose}>
            {t('Cancel')}
          </ActionButton>
          <ActionButton primary disabled={disabled || !slug || duplicate || !body.trim()} onClick={() => void handleSubmit()}>
            {t('Add')}
          </ActionButton>
        </>
      }
    >
      {availableProjects.length > 0 && (
        <div className="harness-field">
          <span className="harness-field-label">{t('Project')}</span>
          <OpenSelect
            className="settings-select"
            ariaLabel={t('Project')}
            value={selectedProjectValue}
            disabled={disabled}
            options={projectOptions}
            onChange={handleSelectProject}
          />
        </div>
      )}
      <label className="harness-field">
        <span className="harness-field-label">{t('Label')}</span>
        <input
          type="text"
          name="new-project-label"
          className="harness-input"
          value={label}
          disabled={disabled}
          onChange={(event) => {
            const next = event.currentTarget.value;
            setLabel(next);
            if (!idTouched) setId(toHarnessSlug(next));
            setFormError('');
          }}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('ID')}</span>
        <input
          type="text"
          name="new-project-id"
          className="harness-input"
          value={id}
          disabled={disabled}
          onChange={(event) => {
            setIdTouched(true);
            setId(event.currentTarget.value);
            setFormError('');
          }}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('Project path')}</span>
        <input
          type="text"
          name="new-project-path"
          className="harness-input"
          value={projectPath}
          disabled={disabled}
          onChange={(event) => setProjectPath(event.currentTarget.value)}
        />
      </label>
      <label className="harness-field">
        <span className="harness-field-label">{t('Body')}</span>
        <textarea
          name="new-project-body"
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
      {visibleError && (
        <p className="harness-field-error" role="alert">
          {visibleError}
        </p>
      )}
    </HarnessModalDialog>
  );
}

function WorkflowRow({
  workflow,
  active,
  context,
  controller,
  onSelect,
}: {
  workflow: RecordValue;
  active: boolean;
  context: PanelContext;
  controller: HarnessController;
  onSelect: (id: string) => void;
}) {
  const id = text(workflow.id);
  const name = text(workflow.name) || id;
  const source = text(workflow.source);
  const overridesBuiltIn = workflow.overridesBuiltIn === true;
  const isBuiltIn = source === 'built-in' || overridesBuiltIn;
  const isCustom = source === 'user' && !overridesBuiltIn;

  const [expanded, setExpanded] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState('');
  const [loaded, setLoaded] = useState<RecordValue | null>(null);
  const [nameDraft, setNameDraft] = useState(name);
  const [descriptionDraft, setDescriptionDraft] = useState(text(workflow.description));
  const [bodyDraft, setBodyDraft] = useState('');
  const [base, setBase] = useState({ name, description: text(workflow.description), body: '' });

  const mountedRef = useRef(true);
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;
  const loadSeqRef = useRef(0);
  const dirtyRef = useRef(false);
  dirtyRef.current =
    nameDraft.trim() !== base.name.trim() ||
    descriptionDraft.trim() !== base.description.trim() ||
    bodyDraft.trim() !== base.body.trim();
  const selfMutatingRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadSeqRef.current += 1;
    };
  }, []);

  const adopt = useCallback(
    (pack: RecordValue) => {
      const nextName = typeof pack.name === 'string' && pack.name ? pack.name : name;
      const nextDescription = typeof pack.description === 'string' ? pack.description : '';
      const nextBody = typeof pack.body === 'string' ? pack.body : '';
      setLoaded(pack);
      setNameDraft(nextName);
      setDescriptionDraft(nextDescription);
      setBodyDraft(nextBody);
      setBase({ name: nextName, description: nextDescription, body: nextBody });
    },
    [name]
  );

  const loadPack = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    setLoadError('');
    try {
      const raw = await context.run<RecordValue>('getWorkflowPack', [id], 'workflow-load', false, true);
      if (!mountedRef.current || seq !== loadSeqRef.current || !expandedRef.current) return;
      if (raw === undefined) {
        setLoadError(t("Couldn't load workflow."));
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
    const refreshIfClean = () => {
      if (!selfMutatingRef.current && expandedRef.current && !dirtyRef.current) void loadPack();
    };
    const stopSetup = subscribeSetupChanges(refreshIfClean);
    const stopWorkflows = subscribeWorkflowOptions(refreshIfClean);
    return () => {
      stopSetup();
      stopWorkflows();
    };
  }, [context.active, loadPack]);

  const handleExpandedChange = (next: boolean) => {
    expandedRef.current = next;
    setExpanded(next);
    if (next) {
      void loadPack();
    } else {
      loadSeqRef.current += 1;
      setLoading(false);
      setLoadError('');
      setLoaded(null);
    }
  };

  const handleSave = async () => {
    if (!loaded) return;
    // `saveWorkflowPack` has no optimistic-concurrency revision in `mixdog-core-config/src/workflow/pack.rs`.
    const payload: RecordValue = {
      ...loaded,
      id,
      name: nameDraft.trim(),
      description: descriptionDraft.trim(),
      body: bodyDraft.trim(),
    };
    selfMutatingRef.current = true;
    try {
      const saved = await context.run<RecordValue>('saveWorkflowPack', [payload]);
      if (!mountedRef.current || saved === undefined) return;
      const next = record(saved);
      adopt(Object.keys(next).length > 0 ? { ...payload, ...next } : payload);
      await controller.reload();
    } finally {
      selfMutatingRef.current = false;
    }
  };

  const handleReset = async () => {
    selfMutatingRef.current = true;
    try {
      const result = await context.run('deleteWorkflow', [id]);
      if (!mountedRef.current || result === undefined) return;
      await controller.reload();
      if (expandedRef.current) await loadPack();
    } finally {
      selfMutatingRef.current = false;
    }
  };

  const handleDelete = async () => {
    selfMutatingRef.current = true;
    try {
      const result = await context.run('deleteWorkflow', [id]);
      if (!mountedRef.current || result === undefined) return;
      expandedRef.current = false;
      setExpanded(false);
      setLoaded(null);
      await controller.reload();
    } finally {
      selfMutatingRef.current = false;
    }
  };

  const dirty =
    nameDraft.trim() !== base.name.trim() ||
    descriptionDraft.trim() !== base.description.trim() ||
    bodyDraft.trim() !== base.body.trim();

  const badge = overridesBuiltIn ? (
    <span className="settings-status settings-status--warning">{t('Modified')}</span>
  ) : isCustom ? (
    <span className="harness-badge-muted">{t('Custom')}</span>
  ) : undefined;

  return (
    <HarnessAccordionRow
      title={name}
      badges={badge}
      collapsible
      expanded={expanded}
      onExpandedChange={handleExpandedChange}
      radio={{
        name: WORKFLOW_RADIO_GROUP,
        checked: active,
        disabled: controller.busy,
        label: name,
        onSelect: () => onSelect(id),
      }}
      radioPlacement="end"
    >
      {loading && !loaded && (
        <p className="harness-preview-status" role="status">
          {t('Loading…')}
        </p>
      )}
      {!loading && loadError && (
        <ErrorNotice failed={t("Couldn't load workflow.")} error={loadError} role="status" onRetry={() => void loadPack()} />
      )}
      {loaded && (
        <HarnessMarkdownEditor
          name={`workflow-body-${id}`}
          ariaLabel={t('{{name}} instructions', { name })}
          header={
            <div className="harness-inline-fields">
              <label className="harness-field">
                <span className="harness-field-label">{t('Name')}</span>
                <input
                  type="text"
                  name={`workflow-name-${id}`}
                  className="harness-input"
                  value={nameDraft}
                  maxLength={64}
                  disabled={controller.busy}
                  onChange={(event) => setNameDraft(event.currentTarget.value)}
                />
              </label>
              <label className="harness-field">
                <span className="harness-field-label">{t('Description')}</span>
                <input
                  type="text"
                  name={`workflow-description-${id}`}
                  className="harness-input"
                  value={descriptionDraft}
                  maxLength={160}
                  disabled={controller.busy}
                  onChange={(event) => setDescriptionDraft(event.currentTarget.value)}
                />
              </label>
            </div>
          }
          value={bodyDraft}
          onChange={setBodyDraft}
          dirty={dirty}
          valid={Boolean(nameDraft.trim() && bodyDraft.trim())}
          busy={controller.busy}
          onSave={handleSave}
          onCancel={() => handleExpandedChange(false)}
          onReset={isBuiltIn ? handleReset : undefined}
          canReset={overridesBuiltIn}
          resetTitle={t('Reset to default?')}
          resetDescription={t('{{name}} returns to the built-in workflow. Your edits are removed.', { name })}
          onDelete={isCustom ? handleDelete : undefined}
          deleteTitle={t('Delete workflow?')}
          deleteDescription={t('{{name}} will be permanently removed.', { name })}
        />
      )}
    </HarnessAccordionRow>
  );
}

function AddWorkflowModal({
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
        body: body.trim(),
      });
      if (mountedRef.current && ok) onClose();
    } finally {
      if (mountedRef.current) setSubmitting(false);
    }
  };

  return (
    <HarnessModalDialog
      title={t('Add workflow')}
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
        <span className="harness-field-label">{t('Name')}</span>
        <input
          type="text"
          name="new-workflow-name"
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
        <span className="harness-field-label">{t('Description')}</span>
        <input
          type="text"
          name="new-workflow-description"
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
          name="new-workflow-body"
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
      {formError && (
        <p className="harness-field-error" role="alert">
          {formError}
        </p>
      )}
    </HarnessModalDialog>
  );
}

export function HarnessFlowPanel(context: PanelContext) {
  const controller = useHarnessController(context, { loadWorkflows: true, loadProjects: true });
  const [addProjectOpen, setAddProjectOpen] = useState(false);
  const [addWorkflowOpen, setAddWorkflowOpen] = useState(false);
  const selfWorkflowNoticeRef = useRef(0);

  const toolModules = record(context.data.toolModules);
  const rawMode = sectionError(context.data, 'toolModules') ? '' : text(toolModules.instructionFiles);
  const instructionFilesMode = (INSTRUCTION_FILE_MODES as readonly string[]).includes(rawMode) ? rawMode : 'off';

  const instructionFileOptions = useMemo(
    () => [
      { value: 'all', label: ['AGENTS.md', 'CLAUDE.md'].join(' + ') },
      { value: 'agents', label: 'AGENTS.md' },
      { value: 'claude', label: 'CLAUDE.md' },
      { value: 'off', label: t('Not used') },
    ],
    []
  );

  const projectFiles = useMemo(() => {
    const items = controller.filesFor('project');
    const common: InstructionFile[] = [];
    const custom: InstructionFile[] = [];
    for (const item of items) {
      if (item.id === COMMON_PROJECT_INSTRUCTION_ID) common.push(item);
      else custom.push(item);
    }
    return [...common, ...custom];
  }, [controller]);

  const existingProjectIds = useMemo(() => new Set(projectFiles.map((item) => item.id)), [projectFiles]);

  const workflows = useMemo(
    () => controller.workflows.filter((workflow) => Boolean(text(workflow.id))),
    [controller.workflows]
  );

  const activeWorkflow = workflows.find((workflow) => workflow.active === true);
  const activeWorkflowId = activeWorkflow ? text(activeWorkflow.id) : text(context.snapshot?.workflow?.id);

  const { reload } = controller;
  useEffect(() => {
    if (context.active === false) return undefined;
    return subscribeWorkflowOptions(() => {
      if (selfWorkflowNoticeRef.current > 0) {
        selfWorkflowNoticeRef.current -= 1;
        return;
      }
      void reload();
    });
  }, [context.active, reload]);

  const handleSelectWorkflow = useCallback(
    async (id: string) => {
      if (!id || id === activeWorkflowId) return;
      const result = await context.run('setWorkflow', [id]);
      if (result !== undefined) {
        selfWorkflowNoticeRef.current += 1;
        announceSetupChange('set_workflow');
        await controller.reload();
      }
    },
    [activeWorkflowId, context, controller]
  );

  const handleCreateWorkflow = useCallback(
    async (payload: RecordValue) => {
      const created = await context.run('createWorkflow', [payload]);
      if (created === undefined) return false;
      await controller.reload();
      return true;
    },
    [context, controller]
  );

  return (
    <HarnessPageShell
      category="flow"
      canReset={false}
      busy={controller.busy}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      <Group title={t('Instruction files')}>
        <SelectRow
          title={t('Project instruction files')}
          value={instructionFilesMode}
          disabled={controller.busy}
          options={instructionFileOptions}
          onChange={(mode) => void context.run('setInstructionFiles', [mode])}
        />
      </Group>

      <Group
        title={t('Project instructions')}
        actions={
          <HarnessAddButton
            ariaLabel={t('Add project instruction')}
            disabled={controller.busy}
            onClick={() => setAddProjectOpen(true)}
          />
        }
      >
        {projectFiles.length > 0
          ? projectFiles.map((item) => <ProjectInstructionRow key={item.id} item={item} controller={controller} />)
          : !controller.loading && <ListEmpty text={t('No project instructions.')} />}
      </Group>

      <Group
        title={t('Workflow source')}
        actions={
          <HarnessAddButton
            ariaLabel={t('Add workflow')}
            disabled={controller.busy}
            onClick={() => setAddWorkflowOpen(true)}
          />
        }
      >
        {workflows.length > 0
          ? workflows.map((workflow) => {
              const id = text(workflow.id);
              return (
                <WorkflowRow
                  key={id}
                  workflow={workflow}
                  active={id === activeWorkflowId}
                  context={context}
                  controller={controller}
                  onSelect={(nextId) => void handleSelectWorkflow(nextId)}
                />
              );
            })
          : !controller.loadingWorkflows && <ListEmpty text={t('No workflows.')} />}
      </Group>

      {addProjectOpen && (
        <AddProjectInstructionModal
          projects={controller.projects}
          existingIds={existingProjectIds}
          busy={controller.busy}
          onSave={controller.saveProjectInstruction}
          onClose={() => setAddProjectOpen(false)}
        />
      )}

      {addWorkflowOpen && (
        <AddWorkflowModal
          busy={controller.busy}
          onCreate={handleCreateWorkflow}
          onClose={() => setAddWorkflowOpen(false)}
        />
      )}
    </HarnessPageShell>
  );
}
