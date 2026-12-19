import { codedErrorCode, displayErrorMessage } from '../shared/coded-error';
import {
  MEMORY_RUNTIME_FAILED,
  MEMORY_RUNTIME_PHASES,
  MEMORY_RUNTIME_UNSUPPORTED_PATH,
  type MemoryOpeningPhase,
} from '../shared/memory-error-codes';
import { t } from './i18n';
import { formatElapsedOrZero } from './text-format';

/** Successful reads stay available while a panel refresh runs in the background. */
export class ProjectEditorCache<T> {
  private entries = new Map<string | null, { value?: T; pending?: Promise<T> }>();

  peek(path: string | null): T | undefined {
    return this.entries.get(path)?.value;
  }

  read(path: string | null, load: () => Promise<T>, refresh = false): Promise<T> {
    let entry = this.entries.get(path);
    if (!entry) {
      entry = {};
      this.entries.set(path, entry);
    }
    if (!refresh && entry.value !== undefined) return Promise.resolve(entry.value);
    if (entry.pending) return entry.pending;
    const target = entry;
    const pending = Promise.resolve()
      .then(load)
      .then((value) => {
        if (target.pending === pending) target.value = value;
        return value;
      })
      .finally(() => {
        if (target.pending === pending) target.pending = undefined;
      });
    target.pending = pending;
    return pending;
  }

  set(path: string | null, value: T): void {
    // Replace the entry so an older read cannot overwrite a successful save.
    this.entries.set(path, { value });
  }

  invalidate(path: string | null): void {
    this.entries.delete(path);
  }
}

export type CoreMemoryEntry = {
  id: number;
  element: string;
  summary: string;
  singleSentence: boolean;
  indexRevision?: string;
  projectId?: string | null;
};

type CoreMemoryRow = {
  id: number | null;
  element?: string;
  summary?: string;
  source?: string;
  index_revision?: string;
  project_id?: string | null;
};

export function parseCoreMemoryEntries(value: unknown): CoreMemoryEntry[] {
  let structured: unknown = value;
  if (typeof value === 'string' && value.trim().startsWith('{')) {
    structured = JSON.parse(value);
  }
  if (structured && typeof structured === 'object' && 'entries' in structured) {
    const rows = (structured as { entries: CoreMemoryRow[] }).entries;
    return rows
      .filter((row): row is CoreMemoryRow & { id: number } => row.source !== 'generated' && row.id !== null)
      .map((row) => ({
        id: row.id,
        element: row.element || '',
        summary: row.summary || row.element || '',
        singleSentence: !row.element || row.element === row.summary,
        indexRevision: row.index_revision,
        projectId: row.project_id ?? null,
      }))
      .sort((a, b) => a.id - b.id);
  }
  const entries: CoreMemoryEntry[] = [];
  for (const line of String(value || '')
    .split('\n')
    .map((entry) => entry.trim())
    .filter(Boolean)) {
    const match = line.match(/^id=(\d+)\s+(.+?)(?:\s+—\s+(.+))?$/);
    if (!match) continue;
    const element = match[2];
    const rawSummary = match[3] || '';
    entries.push({
      id: Number(match[1]),
      element,
      summary: rawSummary || element,
      singleSentence: !rawSummary || element === rawSummary,
    });
  }
  return entries.sort((left, right) => right.id - left.id);
}

export function memoryResultError(value: unknown): string {
  const text = String(value || '').trim();
  return /^(?:core (?:add|edit|delete)(?::| failed)|core:.*(?:not initialized|failed|error)|(?:error|failed)\b)/i.test(
    text
  )
    ? text
    : '';
}

/** The memory runtime's refusal of a read, by its code (shared/memory-error-codes.ts): its opening still runs (the step it reached), or it
 *  ended without the database (its cause, and whether another opening can succeed: a folder the database cannot use stays so until the
 *  user changes it). */
export type MemoryRuntimeState =
  | { kind: 'starting'; phase: MemoryOpeningPhase }
  | { kind: 'failed'; cause: string; retry: boolean };

export function memoryRuntimeState(reason: unknown): MemoryRuntimeState | undefined {
  const code = codedErrorCode(reason);
  if (code && Object.hasOwn(MEMORY_RUNTIME_PHASES, code))
    return { kind: 'starting', phase: MEMORY_RUNTIME_PHASES[code] };
  if (code !== MEMORY_RUNTIME_FAILED && code !== MEMORY_RUNTIME_UNSUPPORTED_PATH) return undefined;
  return { kind: 'failed', cause: displayErrorMessage(reason), retry: code === MEMORY_RUNTIME_FAILED };
}

/** What the pane says when the memory runtime's opening ended without the database: a headline and the user's next step. The refusal's own
 *  text (every step that failed, with the database's own words) stays behind the notice's details. */
export function memoryFailedCopy({ retry }: { retry: boolean }): { summary: string; recovery: string } {
  return retry
    ? { summary: t('Memory could not start.'), recovery: t('See the details for the reason, then try again.') }
    : {
        summary: t('Memory cannot use its data folder.'),
        recovery: t(
          'Rename the folder the details name, or set MIXDOG_DATA_DIR to a folder elsewhere (Mixdog then starts with empty memory; your memories stay in the old folder), then restart Mixdog.'
        ),
      };
}

/** What the pane says while the memory runtime's opening runs, by the step it reached and how long the pane has waited for it. */
export function memoryStartingText({ phase, seconds }: { phase: MemoryOpeningPhase; seconds: number }): string {
  const time = formatElapsedOrZero(seconds * 1000);
  switch (phase) {
    case 'installing':
      return t('Memory is installing its database runtime ({{time}})…', { time });
    case 'creating':
      return t('Memory is creating its database ({{time}})…', { time });
    case 'recovering':
      return t('Memory is recovering its database after an unclean shutdown ({{time}})…', { time });
    case 'preparing':
      return t('Memory is preparing its database ({{time}})…', { time });
    default:
      return t('Memory is starting its database ({{time}})…', { time });
  }
}

type ProjectMemoryScope = { projectId: string | null; entries: CoreMemoryEntry[] };

/** A null path is Common. A project with no independent scope has no entry. */
export type ProjectMemoryCatalog = Map<string | null, ProjectMemoryScope>;

export async function readProjectMemories(
  paths: string[],
  control: (input: Record<string, unknown>) => Promise<unknown>
): Promise<ProjectMemoryCatalog> {
  const byScope = new Map<string | null, CoreMemoryEntry[]>();
  let projectScopes: Array<{ path: string; projectId: string | null }> = [];
  let offset: number | null = 0;
  while (offset !== null) {
    const value = await control({
      action: 'core',
      op: 'list',
      source: 'curated',
      scope_only: true,
      format: 'json',
      project_id: '*',
      project_paths: paths,
      limit: 100,
      offset,
    });
    const failure = memoryResultError(value);
    if (failure) throw new Error(failure);
    const page = typeof value === 'string' ? JSON.parse(value) : value;
    if (!page || !Array.isArray(page.entries) || !Array.isArray(page.projectScopes)) {
      throw new Error(t('Memory is temporarily unavailable.'));
    }
    projectScopes = page.projectScopes;
    for (const entry of parseCoreMemoryEntries(page)) {
      const scope = entry.projectId ?? null;
      const entries = byScope.get(scope) ?? [];
      if (entries.length && entry.indexRevision !== entries[0].indexRevision) {
        throw new Error(t('Memory changed. Refresh the list before editing.'));
      }
      entries.push(entry);
      byScope.set(scope, entries);
    }
    offset = page.nextOffset ?? null;
  }
  for (const entries of byScope.values()) entries.sort((a, b) => a.id - b.id);
  const catalog: ProjectMemoryCatalog = new Map([[null, { projectId: null, entries: byScope.get(null) ?? [] }]]);
  for (const { path, projectId } of projectScopes) {
    // A missing marker (or an explicit Common marker) resolves to null on the host.
    // That must not expose Common's entries or write address through a project editor.
    if (projectId !== null) catalog.set(path, { projectId, entries: byScope.get(projectId) ?? [] });
  }
  return catalog;
}
