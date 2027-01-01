import {
  createProjectWatchRegistry,
  type ChangedPaths,
  type ProjectWatchTarget,
} from '../shared/project-watch-registry';

/** Hears each batch of changes with the `projectWatchKey` of every changed path in the project, or null when the batch
 *  does not say what changed (an overflow, the Node host's watcher): anything may have. */
type ProjectFileChangeListener = (changed: ChangedPaths) => void;
type Bridge = NonNullable<typeof window.mixdogDesktop>;

let unsubscribeBridge: (() => void) | null = null;
// A window on a core connection watches through the core's `fs/watch` (the
// Node host's folder watcher does not exist there: `folderWatch` is an
// operation the core connection does not carry), one watch id per project.
const coreWatches = new Map<string, Pick<ProjectWatchTarget, 'path' | 'changed' | 'lost'>>();
const legacyWatches = new Set<ProjectWatchTarget>();
let unsubscribeFsChanged: (() => void) | null = null;
let unsubscribeCoreStatus: (() => void) | null = null;
let statusSections: object | null = null;
let nextWatchId = 1;
const coreOfSections = new WeakMap<object, Promise<boolean>>();

/** A folder path as one key: no trailing separator, forward slashes, case-folded on Windows. */
export function projectWatchKey(path: string): string {
  const normalized = path.replace(/[\\/]+$/, '').replace(/\\/g, '/');
  return navigator.platform.toLowerCase().includes('win') ? normalized.toLocaleLowerCase() : normalized;
}

function changedInProject(
  projectPath: string,
  change: { readonly changedPaths?: readonly string[]; readonly kind?: string }
): ChangedPaths {
  if (!change.changedPaths?.length) return null;
  const root = projectWatchKey(projectPath);
  const changed = change.changedPaths.map(projectWatchKey);
  const inside = changed.filter((key) => key === root || key.startsWith(`${root}/`));
  // A linked checkout's git dir lies outside its folder. Any other path outside is a spelling that cannot be placed.
  return inside.length < changed.length && change.kind !== 'git' ? null : inside;
}

function isCoreWindow(sections: NonNullable<Bridge['sections']>): Promise<boolean> {
  let asked = coreOfSections.get(sections);
  if (!asked) {
    asked = sections.core().catch(() => false);
    coreOfSections.set(sections, asked);
  }
  return asked;
}

function ensureBridge(): boolean {
  const subscribe = window.mixdogDesktop?.subscribeFolderChanges;
  if (typeof subscribe !== 'function') return false;
  if (!unsubscribeBridge) {
    unsubscribeBridge = subscribe((changedPath) => registry.changed(changedPath));
  }
  return true;
}

function leaveLegacy(target: ProjectWatchTarget): void {
  legacyWatches.delete(target);
  if (legacyWatches.size > 0) return;
  unsubscribeBridge?.();
  unsubscribeBridge = null;
}

function leaveCore(watchId: string): void {
  coreWatches.delete(watchId);
  if (coreWatches.size > 0) return;
  unsubscribeFsChanged?.();
  unsubscribeFsChanged = null;
}

function ensureCoreStatus(sections: NonNullable<Bridge['sections']>): void {
  if (typeof sections.subscribe !== 'function') return;
  if (statusSections === sections && unsubscribeCoreStatus) return;
  unsubscribeCoreStatus?.();
  statusSections = sections;
  let sawReplaceCommit = false;
  unsubscribeCoreStatus = sections.subscribe((push) => {
    if (push.kind === 'replace') {
      sawReplaceCommit = push.stage === 'commit';
      return;
    }
    if (push.kind !== 'status') return;
    const fromReplace = sawReplaceCommit;
    sawReplaceCommit = false;
    if (push.status === 'ready' && !fromReplace) registry.restart();
  });
}

function clearCoreStatus(): void {
  unsubscribeCoreStatus?.();
  unsubscribeCoreStatus = null;
  statusSections = null;
}

async function startWatch(api: Bridge, target: ProjectWatchTarget): Promise<(() => unknown) | undefined> {
  const { sections } = api;
  if (sections && (await isCoreWindow(sections))) {
    if (target.released()) return;
    ensureCoreStatus(sections);
    const watchId = `project-${nextWatchId++}`;
    coreWatches.set(watchId, target);
    unsubscribeFsChanged ??= sections.subscribeFsChanged((change) => {
      const watch = coreWatches.get(change.watchId);
      if (!watch) return;
      if (change.kind === 'lost') {
        leaveCore(change.watchId);
        watch.lost();
        return;
      }
      watch.changed(changedInProject(watch.path, change));
    });
    const release = () => {
      leaveCore(watchId);
      return sections.call('fs/unwatch', { watchId });
    };
    try {
      await sections.call('fs/watch', { watchId, path: target.path, recursive: target.recursive });
    } catch (error) {
      leaveCore(watchId);
      throw error;
    }
    return release;
  }
  if (target.released() || typeof api.folderWatch !== 'function' || !ensureBridge()) return;
  legacyWatches.add(target);
  try {
    await api.folderWatch(target.path, target.recursive);
  } catch (error) {
    leaveLegacy(target);
    throw error;
  }
  return () => {
    leaveLegacy(target);
    return api.folderUnwatch?.(target.path, target.recursive);
  };
}

const registry = createProjectWatchRegistry({
  keyOf: projectWatchKey,
  start: (target) => startWatch(window.mixdogDesktop!, target),
  idle() {
    unsubscribeBridge?.();
    unsubscribeBridge = null;
    unsubscribeFsChanged?.();
    unsubscribeFsChanged = null;
    clearCoreStatus();
  },
});

/** The folder of `projectPath`, gone until now, stands again: its watch, which could not start, is started, and who read
 *  nothing from it reads again. */
export function projectFolderRestored(projectPath: string): void {
  registry.restart();
  registry.changed(projectPath);
}

export function subscribeProjectFileChanges(projectPath: string, listener: ProjectFileChangeListener): () => void {
  const api = window.mixdogDesktop;
  if (!api || !projectPath || (!api.sections && (typeof api.folderWatch !== 'function' || !ensureBridge()))) {
    return () => {};
  }
  return registry.subscribe(projectPath, listener);
}
