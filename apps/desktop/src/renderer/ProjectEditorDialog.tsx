import { Plus } from 'lucide-react';
import { errorMessage } from './editor-pane-session-errors';
import { forwardRef, useEffect, useImperativeHandle, useRef, useState } from 'react';

import type { DesktopProjectSummary } from '../shared/contract';
import type {
  DesktopProjectUndoSnapshotsClearResult,
  DesktopProjectUndoSnapshotsUsage,
} from '../shared/contract-capabilities';
import { confirmAction } from './app-confirm';
import { t } from './i18n';
import { ConnectorSwitchList, type ConnectorSwitchApi } from './connector-switches';
import { ErrorNotice } from './ErrorNotice';
import { memoryAddRow, memoryEditRow, type MemoryControl } from './ProjectMemoryRows';
import { projectIdentity } from './project-catalog-cache';
import { displayProjectTitle } from './project-folder-label';
import { useSidebarPanelDismiss } from './sidebar-panel-surface';
import { Chip } from './ui/chip';
import { Dialog } from './ui/dialog';
import { TextField } from './ui/fields';
import { Group, Row } from './ui/group';
import { Button } from './ui/primitives';
import {
  memoryFailedCopy,
  memoryRuntimeState,
  memoryStartingText,
  ProjectEditorCache,
  readProjectMemories,
  type MemoryRuntimeState,
  type ProjectMemoryCatalog,
} from './project-editor-data';
import { ChangedElsewhere } from './changed-elsewhere';
import { emptyStateHost } from './empty-state-host';
import { formatByteSize } from './worktree-branch-model';

type ProjectEditTarget = { path: string | null; title: string; openId: number };
export interface ProjectEditorDialogHandle {
  /** Opens the editor for a project path, or the common memory for null. */
  open(path: string | null, options?: { confirmRemove?: boolean }): void;
  /** Warms the shared memory catalog. */
  warm(): void;
}

interface ProjectEditorDialogProps {
  /** A sidebar panel passes its activity: going inactive closes the dialog.
   *  A host outside the panels leaves it unset and is never auto-closed. */
  active?: boolean;
  projects: DesktopProjectSummary[];
  onRename(path: string, alias: string): void;
  onRemove(path: string): void;
  onMemoryControl?(input: Record<string, unknown>): Promise<unknown>;
  /** Reads and saves the project's connector switches (tests stub it). */
  connectorApi?: ConnectorSwitchApi;
}

function snapshotBytesText(bytes: number): string {
  return formatByteSize(bytes) || '0 B';
}

function parseUndoSnapshotsUsage(value: unknown): DesktopProjectUndoSnapshotsUsage | null {
  if (!value || typeof value !== 'object') return null;
  const record = value as Record<string, unknown>;
  if (
    typeof record.projectPath !== 'string' ||
    (record.repositoryRoot !== null && (typeof record.repositoryRoot !== 'string' || !record.repositoryRoot.trim())) ||
    typeof record.exists !== 'boolean' ||
    typeof record.bytes !== 'number' ||
    !Number.isSafeInteger(record.bytes) ||
    record.bytes < 0 ||
    typeof record.busy !== 'boolean' ||
    typeof record.canClear !== 'boolean'
  ) {
    return null;
  }
  return {
    projectPath: record.projectPath,
    repositoryRoot: record.repositoryRoot,
    exists: record.exists,
    bytes: record.bytes,
    busy: record.busy,
    canClear: record.canClear,
  };
}

function parseUndoSnapshotsClearResult(value: unknown): DesktopProjectUndoSnapshotsClearResult | null {
  if (!value || typeof value !== 'object') return null;
  const record = value as Record<string, unknown>;
  if (
    typeof record.cleared !== 'boolean' ||
    typeof record.freedBytes !== 'number' ||
    !Number.isSafeInteger(record.freedBytes) ||
    record.freedBytes < 0 ||
    typeof record.remainingBytes !== 'number' ||
    !Number.isSafeInteger(record.remainingBytes) ||
    record.remainingBytes < 0
  ) {
    return null;
  }
  return {
    cleared: record.cleared,
    freedBytes: record.freedBytes,
    remainingBytes: record.remainingBytes,
  };
}

async function readUndoSnapshotsUsage(
  api: ConnectorSwitchApi,
  projectPath: string
): Promise<DesktopProjectUndoSnapshotsUsage> {
  const result = await api.invokeCapability?.({ capability: 'getProjectUndoSnapshots', args: [projectPath] });
  const parsed = parseUndoSnapshotsUsage(result?.value);
  if (!parsed) throw new Error('invalid_undo_snapshots_usage');
  return parsed;
}

function ProjectUndoSnapshotsSection({
  api,
  projectPath,
  active,
}: {
  api?: ConnectorSwitchApi;
  projectPath: string;
  active: boolean;
}) {
  const [usage, setUsage] = useState<DesktopProjectUndoSnapshotsUsage | null>(null);
  const [loading, setLoading] = useState(Boolean(api?.invokeCapability));
  const [readError, setReadError] = useState<unknown>(null);
  const [clearError, setClearError] = useState<{ reason?: unknown } | null>(null);
  const [phase, setPhase] = useState<'idle' | 'confirming' | 'clearing'>('idle');
  const liveRef = useRef(true);
  const actionControllerRef = useRef<AbortController | null>(null);

  useEffect(() => {
    liveRef.current = true;
    setPhase('idle');
    setClearError(null);
    if (!active || !api?.invokeCapability) {
      setLoading(false);
      return () => {
        liveRef.current = false;
        actionControllerRef.current?.abort();
        actionControllerRef.current = null;
      };
    }
    let cancelled = false;
    setLoading(true);
    setReadError(null);
    void readUndoSnapshotsUsage(api, projectPath).then(
      (next) => {
        if (cancelled || !liveRef.current) return;
        setUsage(next);
        setReadError(null);
        setLoading(false);
      },
      (reason) => {
        if (cancelled || !liveRef.current) return;
        setUsage(null);
        setReadError(reason);
        setLoading(false);
      }
    );
    return () => {
      cancelled = true;
      liveRef.current = false;
      actionControllerRef.current?.abort();
      actionControllerRef.current = null;
    };
  }, [active, api, projectPath]);

  const canClear = Boolean(
    active &&
      api?.invokeCapability &&
      !loading &&
      usage?.repositoryRoot &&
      usage.exists &&
      !usage.busy &&
      usage.canClear &&
      phase === 'idle'
  );

  const handleClear = async () => {
    if (!active || !api?.invokeCapability || actionControllerRef.current) return;
    const confirmedUsage = usage;
    if (!confirmedUsage?.repositoryRoot || !confirmedUsage.exists || confirmedUsage.busy || !confirmedUsage.canClear) {
      return;
    }
    const confirmedRoot = confirmedUsage.repositoryRoot;
    const confirmedBytes = confirmedUsage.bytes;
    const confirmedSize = snapshotBytesText(confirmedBytes);
    const controller = new AbortController();
    actionControllerRef.current = controller;
    setPhase('confirming');
    const isCurrent = () => liveRef.current && actionControllerRef.current === controller && !controller.signal.aborted;
    try {
      const approved = await confirmAction(
        t(
          'This permanently deletes the checkpoints ({{size}}) shared by {{repositoryRoot}} and its subprojects. Earlier reviews and Undo/Reapply may become unavailable. Current files, conversations and Git history stay unchanged.',
          { size: confirmedSize, repositoryRoot: confirmedRoot }
        ),
        {
          title: t('Clear all checkpoints?'),
          danger: true,
          confirmLabel: t('Clear all checkpoints'),
          key: `project-undo-snapshots-clear:${confirmedRoot}`,
          signal: controller.signal,
        }
      );
      if (!approved || !isCurrent()) return;

      setPhase('clearing');
      setClearError(null);

      const refreshUsage = async () => {
        try {
          const refreshed = await readUndoSnapshotsUsage(api, projectPath);
          if (isCurrent()) {
            setUsage(refreshed);
            setReadError(null);
          }
        } catch {
          // Keep the clear outcome or actual clear error when refreshing usage fails.
        }
      };

      try {
        const result = parseUndoSnapshotsClearResult(
          (
            await api.invokeCapability({
              capability: 'clearProjectUndoSnapshots',
              args: [projectPath, confirmedRoot, confirmedBytes],
            })
          )?.value
        );
        if (!isCurrent()) return;
        if (!result || (!result.cleared && result.remainingBytes > 0)) {
          setClearError({});
          await refreshUsage();
        } else {
          setUsage({
            ...confirmedUsage,
            bytes: result.remainingBytes,
            exists: result.remainingBytes > 0,
            canClear: result.remainingBytes > 0 && confirmedUsage.canClear,
          });
          setReadError(null);
          if (result.remainingBytes > 0) await refreshUsage();
        }
      } catch (reason) {
        if (!isCurrent()) return;
        setClearError({ reason });
        await refreshUsage();
      }
    } finally {
      if (actionControllerRef.current === controller) {
        actionControllerRef.current = null;
        if (liveRef.current) setPhase('idle');
      }
    }
  };

  let rowTitle = t('Unavailable');
  let rowDescription: string | undefined = t('Checkpoints are unavailable for this project.');
  let rowDescriptionTitle: string | undefined;
  let rowStatus: string | undefined;
  if (loading && !usage) {
    rowTitle = t('Loading…');
    rowDescription = undefined;
  } else if (usage?.repositoryRoot) {
    rowTitle = usage.exists ? snapshotBytesText(usage.bytes) : t('No checkpoints stored');
    if (usage.busy) {
      rowStatus = t('In use');
      rowDescription = t('Wait for running work in this repository to finish before clearing.');
    } else if (usage.exists && !usage.canClear) {
      rowDescription = t('Clearing is unavailable right now.');
    } else {
      rowDescription = t('Shared across {{repositoryRoot}} and any subprojects.', {
        repositoryRoot: usage.repositoryRoot,
      });
      rowDescriptionTitle = usage.repositoryRoot;
    }
  }

  return (
    <Group title={t('Checkpoints')} description={t('Review and undo file changes.')}>
      {readError !== null && !usage ? (
        <div className="projects-notice">
          <ErrorNotice summary={t("Couldn't load checkpoint usage.")} error={readError} />
        </div>
      ) : (
        <>
          <Row
            title={rowTitle}
            description={rowDescription && <span title={rowDescriptionTitle}>{rowDescription}</span>}
            layout="auto"
          >
            {rowStatus && <Chip tone="warn">{rowStatus}</Chip>}
            <Button variant="quiet-danger" disabled={!canClear} onClick={() => void handleClear()}>
              {phase === 'clearing' ? t('Clearing…') : t('Clear all checkpoints')}
            </Button>
          </Row>
          {clearError !== null && (
            <div className="projects-notice">
              <ErrorNotice summary={t("Couldn't clear checkpoints.")} error={clearError.reason} />
            </div>
          )}
        </>
      )}
    </Group>
  );
}

/** Project / common-memory editor dialog. Owns its state and is opened by path. */
export const ProjectEditorDialog = forwardRef<ProjectEditorDialogHandle, ProjectEditorDialogProps>(
  function ProjectEditorDialog(
    { active = true, projects, onRename, onRemove, onMemoryControl, connectorApi = window.mixdogDesktop },
    ref
  ) {
    // Common and project memory share one editor and one injection store.
    const [editTarget, setEditTarget] = useState<ProjectEditTarget | null>(null);
    const [editName, setEditName] = useState('');
    const [editBusy, setEditBusy] = useState(false);
    const [editError, setEditError] = useState('');
    const [editConfirmRemove, setEditConfirmRemove] = useState(false);
    const editOpenRequestRef = useRef(0);
    const memoriesCache = useRef(new ProjectEditorCache<ProjectMemoryCatalog>()).current;
    const [memoryCatalog, setMemoryCatalog] = useState<ProjectMemoryCatalog>();
    const [memoriesLoading, setMemoriesLoading] = useState(false);
    const [memoryRuntime, setMemoryRuntime] = useState<MemoryRuntimeState & { seconds: number }>();
    const [memoryBusy, setMemoryBusy] = useState(false);
    const [memoryDrafts, setMemoryDrafts] = useState<Record<number, string>>({});
    const [addingMemory, setAddingMemory] = useState(false);
    const [addMemoryDraft, setAddMemoryDraft] = useState('');
    const [addMemoryScope, setAddMemoryScope] = useState('');
    const [confirmDeleteMemory, setConfirmDeleteMemory] = useState<number | null>(null);
    const [moveTargets, setMoveTargets] = useState<Record<number, string>>({});
    const projectPathsKey = JSON.stringify(projects.map((project) => project.path));
    const memoryScope = editTarget && memoryCatalog?.get(editTarget.path);
    const memories = memoryScope?.entries ?? [];
    const readMemories = (control: MemoryControl, refresh = false) =>
      memoriesCache.read(projectPathsKey, () => readProjectMemories(JSON.parse(projectPathsKey), control), refresh);
    // The core holds each read until the memory database opens or the read's own wait ends, so a read the opening outlasted
    // is sent again at once: the pane shows the opening's step and how long it has waited for it meanwhile, and the rows once
    // it is open.
    const loadCatalog = (
      control: MemoryControl,
      current: () => boolean,
      failed: (reason: unknown) => void,
      since = Date.now()
    ): void => {
      void readMemories(control).then(
        (catalog) => {
          if (!current()) return;
          setMemoryRuntime(undefined);
          setMemoryCatalog(catalog);
          setMemoriesLoading(false);
        },
        (reason) => {
          if (!current()) return;
          const runtime = memoryRuntimeState(reason);
          setMemoryRuntime(runtime && { ...runtime, seconds: Math.round((Date.now() - since) / 1000) });
          if (runtime?.kind === 'starting') {
            loadCatalog(control, current, failed, since);
            return;
          }
          setMemoriesLoading(false);
          if (!runtime) failed(reason);
        }
      );
    };
    const retryMemories = () => {
      if (!onMemoryControl) return;
      const requestId = editOpenRequestRef.current;
      const current = () => editOpenRequestRef.current === requestId;
      setMemoryRuntime((state) => (state?.kind === 'starting' ? state : undefined));
      setMemoriesLoading(true);
      loadCatalog(onMemoryControl, current, (reason) => setEditError(errorMessage(reason)));
    };
    const refreshMemories = async (afterWrite = false) => {
      if (!onMemoryControl) return;
      const requestId = ++editOpenRequestRef.current;
      // A completed write must not join a pre-write background read. Reload the
      // whole catalog for whichever scope is open; don't show old rows if
      // readback fails after the write committed.
      memoriesCache.invalidate(projectPathsKey);
      try {
        const catalog = await readMemories(onMemoryControl);
        if (editOpenRequestRef.current !== requestId) return;
        setMemoryRuntime(undefined);
        setMemoryCatalog(catalog);
        setMemoryDrafts({});
        setMoveTargets({});
        setConfirmDeleteMemory(null);
      } catch (reason) {
        if (editOpenRequestRef.current !== requestId) return;
        if (afterWrite) setMemoryCatalog(undefined);
        throw reason;
      } finally {
        if (editOpenRequestRef.current === requestId) setMemoriesLoading(false);
      }
    };
    const openEdit = (path: string | null, title: string) => {
      const requestId = ++editOpenRequestRef.current;
      const cachedCatalog = memoriesCache.peek(projectPathsKey);
      setEditName(title);
      setEditError('');
      setEditConfirmRemove(false);
      setMemoryCatalog(cachedCatalog);
      setMemoryDrafts({});
      setAddingMemory(false);
      setConfirmDeleteMemory(null);
      setMoveTargets({});
      setEditTarget({ path, title, openId: requestId });
      setMemoryRuntime(undefined);
      const current = () => editOpenRequestRef.current === requestId;
      const reportError = (reason: unknown) => {
        if (!current()) return;
        const message = errorMessage(reason);
        setEditError((previous) => (previous ? `${previous}\n${message}` : message));
      };
      setMemoriesLoading(Boolean(onMemoryControl) && cachedCatalog === undefined);
      if (onMemoryControl) loadCatalog(onMemoryControl, current, reportError);
    };
    const resetEdit = () => {
      editOpenRequestRef.current += 1;
      setEditTarget(null);
      setEditName('');
      setEditError('');
      setEditConfirmRemove(false);
      setMemoryCatalog(undefined);
      setMemoryDrafts({});
      setAddingMemory(false);
      setAddMemoryDraft('');
      setConfirmDeleteMemory(null);
      setMemoryRuntime(undefined);
    };
    const closeEdit = () => {
      if (editBusy || memoryBusy) return;
      resetEdit();
    };
    useImperativeHandle(ref, () => ({
      open(path, options) {
        if (path === null) {
          openEdit(null, t('Common Memory'));
          return;
        }
        const project = projects.find((entry) => projectIdentity(entry.path) === projectIdentity(path));
        if (!project) return;
        openEdit(project.path, displayProjectTitle(project));
        if (options?.confirmRemove) setEditConfirmRemove(true);
      },
      warm() {
        if (onMemoryControl) void readMemories(onMemoryControl, true).catch(() => {});
      },
    }));
    // Hidden panel, no body portal: collapsing the sidebar or presenting another
    // destination closes the dialog (and disarms a pending removal).
    useSidebarPanelDismiss(active, resetEdit);

    if (!active || !editTarget) return null;
    const stored = projects.find((entry) => entry.path === editTarget.path);
    const storedTitle = stored && displayProjectTitle(stored);
    const changedElsewhere = editTarget.path !== null && storedTitle !== editTarget.title;
    // The title is all this dialog holds of the project's row; memory being typed stays.
    const loadTitle = (title: string) => {
      setEditTarget({ ...editTarget, title });
      setEditName(title);
    };
    const { path } = editTarget;
    const busy = editBusy || memoryBusy;
    const save = () => {
      const alias = editName.trim();
      setEditBusy(true);
      setEditError('');
      try {
        if (path !== null && alias && alias !== editTarget.title) onRename(path, alias);
        setEditBusy(false);
        resetEdit();
      } catch (reason) {
        setEditBusy(false);
        setEditError(errorMessage(reason));
      }
    };
    return (
      <>
        <Dialog
          size="middle"
          title={editTarget.title}
          text={path}
          onClose={closeEdit}
          locked={busy}
          // Memories save per row, so the common editor only closes.
          {...(path === null
            ? { cancel: t('Close') }
            : { onSubmit: save, main: { label: t('Save'), disabled: memoriesLoading || addingMemory } })}
          left={
            path !== null && (
              <Button variant="quiet-danger" disabled={busy} onClick={() => setEditConfirmRemove(true)}>
                {t('Remove')}
              </Button>
            )
          }
          notice={
            changedElsewhere && <ChangedElsewhere onReload={storedTitle ? () => loadTitle(storedTitle) : undefined} />
          }
          error={editError ? { error: editError } : ''}
        >
          {path !== null && (
            <Group>
              <Row title={t('Name')} description={t('Changes the display name without renaming the folder.')}>
                <TextField
                  name="project-alias"
                  value={editName}
                  maxLength={120}
                  disabled={editBusy}
                  label={t('Project display name')}
                  onChange={setEditName}
                />
              </Row>
            </Group>
          )}
          {path !== null && (
            <Group title={t('Connectors')}>
              <ConnectorSwitchList api={connectorApi} kind="project" target={path} />
            </Group>
          )}
          {onMemoryControl && (
            <Group
              title={t('Instructions')}
              description={t(
                'Saved memories are included in new conversations. Common memories apply to every project.'
              )}
              actions={
                <div className="projects-memory-head-actions">
                  <Button
                    size="sm"
                    disabled={memoryBusy || memoriesLoading}
                    onClick={() => {
                      setMemoryBusy(true);
                      setEditError('');
                      setMoveTargets({});
                      setConfirmDeleteMemory(null);
                      void refreshMemories()
                        .catch((reason) => {
                          const runtime = memoryRuntimeState(reason);
                          if (!runtime) {
                            setEditError(errorMessage(reason));
                            return;
                          }
                          setMemoryRuntime({ ...runtime, seconds: 0 });
                          if (runtime.kind === 'starting') retryMemories();
                        })
                        .finally(() => setMemoryBusy(false));
                    }}
                  >
                    {t('Refresh')}
                  </Button>
                  <Button
                    size="sm"
                    icon={<Plus size={14} aria-hidden="true" />}
                    disabled={memoriesLoading || memoryBusy || addingMemory || !memoryScope}
                    aria-label={t('Add memory')}
                    onClick={() => {
                      setAddingMemory(true);
                      setAddMemoryDraft('');
                      setAddMemoryScope(path ?? '');
                      setConfirmDeleteMemory(null);
                    }}
                  >
                    {t('Add')}
                  </Button>
                </div>
              }
            >
              <div className="projects-memory-editor" aria-busy={memoriesLoading}>
                {addingMemory &&
                  !memoriesLoading &&
                  memoryCatalog &&
                  memoryScope &&
                  memoryAddRow({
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
                  })}
                {memoriesLoading && memoryRuntime?.kind !== 'starting' && (
                  <p className="projects-memory-empty mx-empty-state" ref={emptyStateHost}>
                    {t('Loading…')}
                  </p>
                )}
                {memoryRuntime?.kind === 'starting' && (
                  <p className="projects-memory-empty mx-empty-state" role="status" ref={emptyStateHost}>
                    {memoryStartingText(memoryRuntime)}
                  </p>
                )}
                {!memoriesLoading && memoryRuntime?.kind === 'failed' && (
                  <div className="projects-notice">
                    <ErrorNotice
                      error={memoryRuntime.cause}
                      {...memoryFailedCopy(memoryRuntime)}
                      onRetry={memoryRuntime.retry ? retryMemories : undefined}
                      retryDisabled={memoryBusy}
                    />
                  </div>
                )}
                {!memoriesLoading &&
                  memoryCatalog &&
                  memoryScope &&
                  memories.map((entry) =>
                    memoryEditRow({
                      entry,
                      moveTarget: moveTargets[entry.id] ?? path ?? '',
                      memoryDrafts,
                      memoryBusy,
                      memoriesLoading,
                      confirmDeleteMemory,
                      sourceProjectId: memoryScope.projectId,
                      projects,
                      memoryCatalog,
                      onMemoryControl,
                      refreshMemories,
                      setMemoryDrafts,
                      setMoveTargets,
                      setConfirmDeleteMemory,
                      setEditError,
                      setMemoryBusy,
                    })
                  )}
                {!memoriesLoading && memoryCatalog && !memoryScope && (
                  <p className="projects-memory-empty mx-empty-state" ref={emptyStateHost}>
                    {t('Memory is temporarily unavailable.')}
                  </p>
                )}
                {!memoriesLoading && memoryScope && memories.length === 0 && !addingMemory && (
                  <p className="projects-memory-empty mx-empty-state" ref={emptyStateHost}>
                    {t('No memories yet.')}
                  </p>
                )}
              </div>
            </Group>
          )}
          {path !== null && (
            <ProjectUndoSnapshotsSection
              key={`${editTarget.openId}:${path}`}
              api={window.mixdogDesktop}
              projectPath={path}
              active={active}
            />
          )}
        </Dialog>
        {editConfirmRemove && path !== null && (
          <Dialog
            size="question"
            title={t('Remove {{name}}?', { name: editTarget.title })}
            onClose={() => setEditConfirmRemove(false)}
            main={{
              label: t('Remove'),
              danger: true,
              onClick: () => {
                resetEdit();
                onRemove(path);
              },
            }}
          />
        )}
      </>
    );
  }
);
