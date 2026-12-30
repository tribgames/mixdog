import type { Dispatch, SetStateAction } from 'react';
import type { DesktopProjectSummary } from '../shared/contract';
import { errorMessage } from './editor-pane-session-errors';
import { t } from './i18n';
import { memoryResultError, type CoreMemoryEntry, type ProjectMemoryCatalog } from './project-editor-data';
import { displayProjectFolder } from './project-folder-label';
import { TextArea } from './ui/fields';
import { Row } from './ui/group';
import { Button } from './ui/primitives';
import { Select } from './ui/select';

export type MemoryControl = (input: Record<string, unknown>) => Promise<unknown>;

/** One memory write: a result that reports a failure rejects, and a success
 *  rereads the open editor's catalog. */
function writeMemory(
  onMemoryControl: MemoryControl,
  input: Record<string, unknown>,
  refresh: () => Promise<void>
): Promise<void> {
  return onMemoryControl(input).then((value) => {
    const failure = memoryResultError(value);
    if (failure) throw new Error(failure);
    return refresh();
  });
}

type MemoryWriteIo = {
  onMemoryControl: MemoryControl;
  refreshMemories(afterWrite?: boolean): Promise<void>;
  setEditError(value: string): void;
  setMemoryBusy(value: boolean): void;
};

function submitMemoryWrite(io: MemoryWriteIo, input: Record<string, unknown>, onWritten?: () => void): void {
  io.setMemoryBusy(true);
  io.setEditError('');
  void writeMemory(io.onMemoryControl, input, () => io.refreshMemories(true))
    .then(onWritten)
    .catch((reason) => io.setEditError(errorMessage(reason)))
    .finally(() => io.setMemoryBusy(false));
}

/** Scope picker shared by the add row and every saved row: Common plus one
 *  option per project. */
function memoryScopeSelect({
  value,
  disabled,
  projects,
  memoryCatalog,
  onChange,
}: {
  value: string;
  disabled: boolean;
  projects: DesktopProjectSummary[];
  memoryCatalog: ProjectMemoryCatalog;
  onChange(value: string): void;
}) {
  return (
    <>
      <span className="projects-memory-scope">{t('Scope')}</span>
      <Select
        size="sm"
        width={160}
        label={t('Memory scope')}
        disabled={disabled}
        value={value}
        options={[
          { value: '', label: t('Common') },
          ...projects.map((project) => ({
            value: project.path,
            label: project.alias || project.name || displayProjectFolder(project.path),
            disabled: !memoryCatalog.has(project.path),
          })),
        ]}
        onChange={onChange}
      />
    </>
  );
}

/** Add row of the memory editor, in the saved rows' shape: its scope at the
 *  title's end, the text, then the actions. */
export function memoryAddRow({
  addMemoryDraft,
  addMemoryScope,
  memoryBusy,
  projects,
  memoryCatalog,
  onMemoryControl,
  refreshMemories,
  setAddMemoryDraft,
  setAddMemoryScope,
  setAddingMemory,
  setEditError,
  setMemoryBusy,
}: {
  addMemoryDraft: string;
  addMemoryScope: string;
  memoryBusy: boolean;
  projects: DesktopProjectSummary[];
  memoryCatalog: ProjectMemoryCatalog;
  onMemoryControl: MemoryControl;
  refreshMemories(afterWrite?: boolean): Promise<void>;
  setAddMemoryDraft(value: string): void;
  setAddMemoryScope(value: string): void;
  setAddingMemory(value: boolean): void;
  setEditError(value: string): void;
  setMemoryBusy(value: boolean): void;
}) {
  const target = memoryCatalog.get(addMemoryScope || null);
  return (
    <Row
      title={t('Add memory')}
      layout="wide"
      side={memoryScopeSelect({
        value: addMemoryScope,
        disabled: memoryBusy,
        projects,
        memoryCatalog,
        onChange: setAddMemoryScope,
      })}
    >
      <TextArea
        label={t('Memory text')}
        value={addMemoryDraft}
        autoFocus
        disabled={memoryBusy}
        placeholder={t('What should be remembered?')}
        onChange={setAddMemoryDraft}
      />
      <div className="projects-memory-actions">
        <Button
          variant="quiet"
          size="sm"
          disabled={memoryBusy}
          onClick={() => {
            setAddingMemory(false);
            setAddMemoryDraft('');
          }}
        >
          {t('Cancel')}
        </Button>
        <Button
          size="sm"
          disabled={memoryBusy || !target || !addMemoryDraft.trim()}
          onClick={() => {
            if (!target) return;
            submitMemoryWrite(
              { onMemoryControl, refreshMemories, setEditError, setMemoryBusy },
              {
                action: 'core',
                op: 'add',
                summary: addMemoryDraft.trim(),
                verbatim: true,
                project_id: target.projectId ?? 'common',
                ...(addMemoryScope ? { destination_cwd: addMemoryScope } : {}),
              },
              () => {
                setAddingMemory(false);
                setAddMemoryDraft('');
              }
            );
          }}
        >
          {t('Add')}
        </Button>
      </div>
    </Row>
  );
}

/** One saved memory: its scope (which can move it to another project), its
 *  text, and the save/delete pair that writes through the memory control. */
export function memoryEditRow({
  entry,
  moveTarget,
  memoryDrafts,
  memoryBusy,
  memoriesLoading,
  confirmDeleteMemory,
  sourceProjectId,
  projects,
  memoryCatalog,
  onMemoryControl,
  refreshMemories,
  setMemoryDrafts,
  setMoveTargets,
  setConfirmDeleteMemory,
  setEditError,
  setMemoryBusy,
}: {
  entry: CoreMemoryEntry;
  moveTarget: string;
  memoryDrafts: Record<number, string>;
  memoryBusy: boolean;
  memoriesLoading: boolean;
  confirmDeleteMemory: number | null;
  sourceProjectId: string | null;
  projects: DesktopProjectSummary[];
  memoryCatalog: ProjectMemoryCatalog;
  onMemoryControl: MemoryControl;
  refreshMemories(afterWrite?: boolean): Promise<void>;
  setMemoryDrafts: Dispatch<SetStateAction<Record<number, string>>>;
  setMoveTargets: Dispatch<SetStateAction<Record<number, string>>>;
  setConfirmDeleteMemory(value: number | null): void;
  setEditError(value: string): void;
  setMemoryBusy(value: boolean): void;
}) {
  const draft = memoryDrafts[entry.id] ?? entry.summary;
  const target = memoryCatalog.get(moveTarget || null);
  const source = sourceProjectId ?? 'common';
  return (
    <Row
      key={entry.id}
      title={`#${entry.id}`}
      layout="wide"
      side={memoryScopeSelect({
        value: moveTarget,
        disabled: memoryBusy || memoriesLoading,
        projects,
        memoryCatalog,
        onChange: (value) => setMoveTargets((current) => ({ ...current, [entry.id]: value })),
      })}
    >
      <TextArea
        label={t('Memory text')}
        value={draft}
        disabled={memoryBusy || memoriesLoading}
        onChange={(value) => setMemoryDrafts((current) => ({ ...current, [entry.id]: value }))}
      />
      <div className="projects-memory-actions">
        <Button
          variant={confirmDeleteMemory === entry.id ? 'danger' : 'quiet-danger'}
          size="sm"
          disabled={memoryBusy}
          onClick={() => {
            if (confirmDeleteMemory !== entry.id) {
              setConfirmDeleteMemory(entry.id);
              return;
            }
            submitMemoryWrite(
              { onMemoryControl, refreshMemories, setEditError, setMemoryBusy },
              {
                action: 'core',
                op: 'delete',
                id: entry.id,
                index_revision: entry.indexRevision,
                project_id: source,
              },
              () => setConfirmDeleteMemory(null)
            );
          }}
        >
          {confirmDeleteMemory === entry.id ? t('Confirm delete') : t('Delete')}
        </Button>
        <Button
          size="sm"
          disabled={
            memoryBusy ||
            !target ||
            !draft.trim() ||
            (draft.trim() === entry.summary && target.projectId === sourceProjectId)
          }
          onClick={() => {
            if (!target) return;
            const summary = draft.trim();
            submitMemoryWrite(
              { onMemoryControl, refreshMemories, setEditError, setMemoryBusy },
              {
                action: 'core',
                op: 'edit',
                id: entry.id,
                index_revision: entry.indexRevision,
                element: entry.singleSentence ? summary : entry.element,
                summary,
                verbatim: true,
                project_id: source,
                target_project_id: target.projectId ?? 'common',
                ...(moveTarget ? { destination_cwd: moveTarget } : {}),
              }
            );
          }}
        >
          {t('Save')}
        </Button>
      </div>
    </Row>
  );
}
