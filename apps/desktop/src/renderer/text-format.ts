import type { RecordValue, Project } from './desktop-types';
import { uiTimeUnit } from './ui-format';
import type { NavigationSelection, WorkspaceSelection } from './navigation';
import { MAIN_BROWSER_PAGE_PREFIX } from '../shared/contract-browser';

export function asRecord(value: unknown): RecordValue | null {
  return value !== null && typeof value === 'object' ? (value as RecordValue) : null;
}

/** Last `/`-separated segment of a repository-relative path. */
export function fileBaseName(path: string): string {
  const slash = path.lastIndexOf('/');
  return slash >= 0 ? path.slice(slash + 1) : path;
}

export function byteSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** The last path segment of a URL, the name a saved link gets. */
export function linkFileName(url: string): string {
  try {
    const segment = new URL(url).pathname.split('/').filter(Boolean).at(-1) || '';
    return decodeURIComponent(segment) || 'download';
  } catch {
    return 'download';
  }
}

export function displayProject(project: Project | null | undefined) {
  if (!project) return { name: '', path: '' };
  const chunks = project.replace(/[\\/]+$/, '').split(/[\\/]/);
  return { name: chunks.at(-1) || project, path: project };
}

export function navigationKey(selection: WorkspaceSelection) {
  if (selection.kind === 'new') return `new:${selection.draftId || 'default'}`;
  if (selection.kind === 'project') return `project:${selection.path}`;
  if (selection.kind === 'file') {
    return selection.accessToken
      ? `file-access:${selection.accessToken}`
      : `file:${selection.project}:${selection.rel}`;
  }
  if (selection.kind === 'studio') return `studio:${selection.id}`;
  if (selection.kind === 'terminal') return `terminal:${selection.id}`;
  if (selection.kind === 'browser') return `browser:${selection.id}`;
  if (selection.kind === 'pull-request') {
    return `pull-request:${selection.project}:${selection.number}:${selection.mode}:${selection.instanceId || 'default'}`;
  }
  if (selection.kind === 'diff') {
    return `diff:${selection.project}:${selection.source}:${selection.hash || ''}:${selection.rel}`;
  }
  return `session:${selection.id}`;
}

// Every call mints an independent draft tab (Chrome-style Ctrl+N): the unique
// draftId keeps navigationKey distinct so multiple New task tabs can coexist.
export function newDraftSelection(): NavigationSelection {
  return { kind: 'new', draftId: workspaceInstanceId() };
}

function workspaceInstanceId(): string {
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

export function newStudioSelection(): Extract<WorkspaceSelection, { kind: 'studio' }> {
  return { kind: 'studio', id: workspaceInstanceId() };
}

export function newTerminalSelection(cwd?: string): Extract<WorkspaceSelection, { kind: 'terminal' }> {
  return { kind: 'terminal', id: `terminal:${workspaceInstanceId()}`, ...(cwd ? { cwd } : {}) };
}

export function newBrowserSelection(url: string, title?: string): Extract<WorkspaceSelection, { kind: 'browser' }> {
  return {
    kind: 'browser',
    id: `${MAIN_BROWSER_PAGE_PREFIX}${workspaceInstanceId()}`,
    url,
    ...(title ? { title } : {}),
  };
}

/** Strip title of a browser tab: the page title, else the page's host. */
export function browserTabTitle(selection: Extract<WorkspaceSelection, { kind: 'browser' }>): string {
  if (selection.title) return selection.title;
  try {
    return new URL(selection.url).host || selection.url;
  } catch {
    return selection.url;
  }
}

export function textOf(value: unknown): string {
  if (typeof value === 'string') return value;
  if (value === null || value === undefined) return '';
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

export function publicThinkingSummary(value: unknown) {
  const record = asRecord(value);
  if (!record) return '';
  const text = record.publicSummary ?? record.publicReasoningSummary;
  return typeof text === 'string' ? text.trim() : '';
}

export function oneLine(value: unknown, max = 180) {
  const text = String(value || '')
    .replace(/\s+/g, ' ')
    .trim();
  return text.length > max ? `${text.slice(0, Math.max(1, max - 1)).trimEnd()}…` : text;
}

export function formatElapsed(value: unknown): string {
  const elapsedMs = Math.max(0, Number(value) || 0);
  if (elapsedMs < 1_000) return '';
  const seconds = Math.floor(elapsedMs / 1_000);
  if (seconds < 60) return uiTimeUnit(seconds, 'second');
  const minutes = Math.floor(seconds / 60);
  const remainder = seconds % 60;
  // Compact: a zero tail is dropped, and every unit after the first is
  // zero-padded so a running timer keeps its width (`1m 05s`, `2h 03m 09s`).
  if (minutes >= 60) {
    return [
      uiTimeUnit(Math.floor(minutes / 60), 'hour'),
      minutes % 60 || remainder ? uiTimeUnit(minutes % 60, 'minute', true) : '',
      remainder ? uiTimeUnit(remainder, 'second', true) : '',
    ]
      .filter(Boolean)
      .join(' ');
  }
  const text = uiTimeUnit(minutes, 'minute');
  return remainder ? `${text} ${uiTimeUnit(remainder, 'second', true)}` : text;
}

export const TURN_LOCKED_SLASH_COMMANDS = new Set(['clear', 'resume', 'outputstyle', 'effort', 'fast', 'fork']);

export async function copyTextToClipboard(value: string) {
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(value);
    return;
  }
  const focused = document.activeElement;
  const selection = window.getSelection();
  const ranges = selection
    ? Array.from({ length: selection.rangeCount }, (_, index) => selection.getRangeAt(index).cloneRange())
    : [];
  const inputSelection =
    focused instanceof HTMLInputElement || focused instanceof HTMLTextAreaElement
      ? { start: focused.selectionStart, end: focused.selectionEnd, direction: focused.selectionDirection }
      : null;
  const input = document.createElement('textarea');
  input.value = value;
  input.setAttribute('readonly', '');
  input.style.position = 'fixed';
  input.style.opacity = '0';
  try {
    document.body.appendChild(input);
    input.select();
    if (!document.execCommand('copy')) throw new Error('Copy failed');
  } finally {
    input.remove();
    if (focused instanceof HTMLElement && focused.isConnected) {
      focused.focus({ preventScroll: true });
      if (
        inputSelection?.start != null &&
        inputSelection.end != null &&
        (focused instanceof HTMLInputElement || focused instanceof HTMLTextAreaElement)
      ) {
        focused.setSelectionRange(inputSelection.start, inputSelection.end, inputSelection.direction ?? undefined);
      }
    }
    if (selection) {
      selection.removeAllRanges();
      for (const range of ranges) selection.addRange(range);
    }
  }
}
