import type { RecordValue, Project } from './desktop-types';
import { uiTimeUnit } from './ui-format';
import type { NavigationSelection, WorkspaceSelection } from './nav-types';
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

export function formatByteSize(bytes: number): string {
  if (!(bytes > 0)) return '';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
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

const ELAPSED_UNITS = [
  [86_400, 'day'],
  [3_600, 'hour'],
  [60, 'minute'],
  [1, 'second'],
] as const;

export function formatElapsed(value: unknown): string {
  const elapsedMs = Math.max(0, Number(value) || 0);
  if (elapsedMs < 1_000) return '';
  let rest = Math.floor(elapsedMs / 1_000);
  const parts = ELAPSED_UNITS.map(([size, unit]) => {
    const count = Math.floor(rest / size);
    rest %= size;
    return [count, unit] as const;
  });
  const first = parts.findIndex(([count]) => count > 0);
  let last = parts.length - 1;
  while (last > first && parts[last][0] === 0) last -= 1;
  // Compact: a zero tail is dropped, and every unit after the first is
  // zero-padded so a running timer keeps its width (`1m 05s`, `2h 03m 09s`, `3d 04h`).
  return parts
    .slice(first, last + 1)
    .map(([count, unit], index) => uiTimeUnit(count, unit, index > 0))
    .join(' ');
}

/** `formatElapsed` for a readout that names a time even at zero (`0s`). */
export function formatElapsedOrZero(value: unknown): string {
  return formatElapsed(value) || uiTimeUnit(0, 'second');
}

/** A turn's working time as its live row and its end read it: `45s`, `1m 3s`, and from an hour on `2h 5m` (no seconds); ''
 *  under a second. */
export function formatTurnDuration(value: unknown): string {
  const total = Math.floor(Math.max(0, Number(value) || 0) / 1_000);
  if (total < 1) return '';
  const hours = Math.floor(total / 3_600);
  const minutes = Math.floor((total % 3_600) / 60);
  const seconds = total % 60;
  const parts: string[] = [];
  if (hours) parts.push(uiTimeUnit(hours, 'hour'));
  if (minutes) parts.push(uiTimeUnit(minutes, 'minute'));
  if (!hours && (seconds || !minutes)) parts.push(uiTimeUnit(seconds, 'second'));
  return parts.join(' ');
}

/** `formatElapsed`'s form for narrow places: `1:05`, `2:03:09` past an hour, `0:00` under a second. */
export function formatCompactElapsed(value: unknown): string {
  const elapsedMs = Number(value);
  const total = Number.isFinite(elapsedMs) && elapsedMs > 0 ? Math.floor(elapsedMs / 1_000) : 0;
  const hours = Math.floor(total / 3_600);
  const minutes = Math.floor((total % 3_600) / 60);
  const seconds = String(total % 60).padStart(2, '0');
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, '0')}:${seconds}` : `${minutes}:${seconds}`;
}

export const TURN_LOCKED_SLASH_COMMANDS = new Set([
  'clear',
  'resume',
  'outputstyle',
  'effort',
  'fast',
  'persistent',
  'fork',
]);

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
