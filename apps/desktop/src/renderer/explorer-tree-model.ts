import type { DesktopDirEntry, DesktopGitStatus } from '../shared/contract';
import { sortExplorerEntries } from './explorer-logic';
import { projectWatchKey } from './project-file-changes';

/** Git decorations for the tree: each changed file's one-letter badge, and
 *  every ancestor folder of a change. Outside a repository both stay empty. */
export function explorerGitDecorations(status: DesktopGitStatus | null): {
  gitFiles: Map<string, string>;
  gitDirs: Set<string>;
} {
  const gitFiles = new Map<string, string>();
  const gitDirs = new Set<string>();
  if (!status?.repository) return { gitFiles, gitDirs };
  for (const file of status.files || []) {
    const rel = String(file.path || '').replace(/\\/g, '/');
    if (!rel) continue;
    const badge = file.untracked ? 'U' : String(file.index || '').trim() || String(file.worktree || '').trim() || 'M';
    gitFiles.set(rel, badge);
    let parent = rel;
    while (parent.includes('/')) {
      parent = parent.slice(0, parent.lastIndexOf('/'));
      gitDirs.add(parent);
    }
  }
  return { gitFiles, gitDirs };
}

/** Row class for a file's Git badge; files without one stay undecorated. */
export function explorerGitClass(badge?: string): string {
  if (!badge) return '';
  if (badge === 'U' || badge === 'A' || badge === '?') return ' git-added';
  return badge === 'D' ? ' git-deleted' : ' git-modified';
}

/** One directory level. `entries` stays undefined until it has been listed. */
export interface ExplorerDirState {
  entries?: DesktopDirEntry[];
  expanded: boolean;
  error?: string;
}

/** The tree: directory rel path ("" is the project root) → its listed level. */
export type ExplorerDirs = ReadonlyMap<string, ExplorerDirState>;

export interface ExplorerDirListing {
  rel: string;
  entries: DesktopDirEntry[];
}

/** One flattened visible row: the shared coordinate space for keyboard
 *  navigation, shift ranges, type-ahead and indent guides. */
export interface ExplorerRow {
  rel: string;
  name: string;
  dir: boolean;
  level: number;
  parentRel: string;
  expanded: boolean;
  error?: string;
}

/** Parent directory of a rel path; the project root answers "". */
export function explorerParentRel(rel: string): string {
  return rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : '';
}

/** Child rel path; the root parent contributes no leading separator. */
export function explorerChildRel(parentRel: string, name: string): string {
  return parentRel ? `${parentRel}/${name}` : name;
}

/** Absolute path of a rel entry (Copy path / Shift+Alt+C, the tab's Copy
 *  Path) in the project path's own separator style: a Windows project never
 *  yields a mixed `C:\project/src/app.ts`. */
export function explorerAbsolutePath(projectPath: string, rel: string): string {
  const separator = projectPath.includes('\\') ? '\\' : '/';
  return `${projectPath.replace(/[\\/]+$/, '')}${separator}${rel.replace(/[\\/]+/g, separator)}`;
}

/** Merge a partial state into one directory; unseen directories start collapsed, the root open. */
export function patchExplorerDir(dirs: ExplorerDirs, rel: string, next: Partial<ExplorerDirState>): ExplorerDirs {
  const map = new Map(dirs);
  map.set(rel, { expanded: rel === '', ...map.get(rel), ...next });
  return map;
}

/** Refresh apply: fresh listings replace the directories the tree still knows,
 *  an earlier failure's error included, and the root even before it is known.
 *  A directory that disappeared while the listings were in flight is skipped
 *  instead of being resurrected without its expansion state. */
export function withExplorerDirEntries(dirs: ExplorerDirs, listings: readonly ExplorerDirListing[]): ExplorerDirs {
  const next = new Map(dirs);
  for (const { rel, entries } of listings) {
    const expanded = next.get(rel)?.expanded ?? (rel === '' ? true : undefined);
    if (expanded !== undefined) next.set(rel, { expanded, entries });
  }
  return next;
}

/** Watcher apply: only a directory that was already listed and whose contents
 *  really changed (or whose last listing failed) repaints, so a quiet poll never
 *  re-renders the tree. */
export function withChangedExplorerDirEntries(
  dirs: ExplorerDirs,
  rel: string,
  entries: DesktopDirEntry[]
): ExplorerDirs {
  const existing = dirs.get(rel);
  if (!existing?.entries) return dirs;
  if (!existing.error && JSON.stringify(existing.entries) === JSON.stringify(entries)) return dirs;
  return withExplorerDirEntries(dirs, [{ rel, entries }]);
}

/** Directories a full refresh re-lists: the root, listed yet or not, plus everything expanded. */
export function explorerRefreshTargets(dirs: ExplorerDirs): string[] {
  return ['', ...[...dirs.entries()].filter(([rel, state]) => rel && state.expanded).map(([rel]) => rel)];
}

/** The listed directories a batch of changes touches: the one that holds a changed entry, a changed directory itself,
 *  and the levels under it (a renamed or removed folder takes them along). `changed` holds `projectWatchKey`s; null is a
 *  batch that does not say what changed and touches every one. */
export function explorerTouchedDirs(
  dirs: ExplorerDirs,
  projectPath: string,
  changed: readonly string[] | null
): string[] {
  const listed = [...dirs.entries()].filter(([, state]) => state.entries).map(([rel]) => rel);
  if (!changed) return listed;
  const entries = new Set(changed);
  const holders = new Set(changed.map(explorerParentRel));
  const root = projectWatchKey(projectPath);
  return listed.filter((rel) => {
    const key = rel ? projectWatchKey(`${root}/${rel}`) : root;
    if (holders.has(key)) return true;
    for (let at = key; at.length >= root.length && at; at = explorerParentRel(at)) if (entries.has(at)) return true;
    return false;
  });
}

/** Collapse All enablement: some non-root directory is currently expanded. */
export function explorerHasExpandedDirs(dirs: ExplorerDirs): boolean {
  return [...dirs.entries()].some(([rel, state]) => rel !== '' && state.expanded);
}

/** Collapse All: every non-root directory folds. An already folded tree keeps
 *  its identity so the pane skips the re-render. */
export function collapseExplorerDirs(dirs: ExplorerDirs): ExplorerDirs {
  let changedAny = false;
  const next = new Map(dirs);
  for (const [rel, state] of next) {
    if (rel === '' || !state.expanded) continue;
    next.set(rel, { ...state, expanded: false });
    changedAny = true;
  }
  return changedAny ? next : dirs;
}

/** Flattened visible rows, depth-first, directories first per level. A failed
 *  directory contributes one error row in place of its children. */
export function explorerVisibleRows(dirs: ExplorerDirs): ExplorerRow[] {
  const out: ExplorerRow[] = [];
  const walk = (rel: string, level: number): void => {
    const state = dirs.get(rel);
    if (!state?.expanded) return;
    if (state.error) {
      out.push({
        rel: `${rel}\u0000error`,
        name: state.error,
        dir: false,
        level,
        parentRel: rel,
        expanded: false,
        error: state.error,
      });
      return;
    }
    if (!state.entries) return;
    for (const entry of sortExplorerEntries(state.entries)) {
      const childRel = explorerChildRel(rel, entry.name);
      const expanded = entry.dir && Boolean(dirs.get(childRel)?.expanded);
      out.push({ rel: childRel, name: entry.name, dir: entry.dir, level, parentRel: rel, expanded });
      if (entry.dir && expanded) walk(childRel, level + 1);
    }
  };
  walk('', 0);
  return out;
}

type ExplorerRevealStep = { kind: 'load' | 'expand'; rel: string } | { kind: 'pending' | 'blocked' | 'ready' };

export function explorerRevealStep(dirs: ExplorerDirs, rel: string): ExplorerRevealStep {
  const segments = rel.split('/');
  let cursor = '';
  for (let index = 0; index < segments.length - 1; index += 1) {
    cursor = explorerChildRel(cursor, segments[index]);
    const state = dirs.get(cursor);
    if (!state?.entries) return state?.expanded ? { kind: 'pending' } : { kind: 'load', rel: cursor };
    if (state.error) return { kind: 'blocked' };
    if (!state.expanded) return { kind: 'expand', rel: cursor };
  }
  return { kind: 'ready' };
}
