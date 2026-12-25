import type { App, BaseWindow, BrowserWindow, WebContents } from 'electron';

export const MAX_LISTED_ELECTRON_PROCESSES = 32;

type TaggedRendererRole =
  | 'capture'
  | 'computer-cursor'
  | 'computer-pill'
  | 'computer-som'
  | 'desktop-pet'
  | 'file-snapshot'
  | 'host-confirm'
  | 'remote-host'
  | 'remote-screen-indicator'
  | 'remote-webrtc-sender'
  | 'visualize-export';

export type RendererRole = TaggedRendererRole | 'local-shell' | 'server-shell' | 'browser-page' | 'unclassified';

export type ElectronProcessRole =
  | 'main'
  | 'gpu'
  | 'utility'
  | 'zygote'
  | 'sandbox-helper'
  | 'plugin'
  | 'other-electron'
  | RendererRole
  | 'shared-renderer'
  | 'unattributed-renderer';

type RendererContents = Pick<WebContents, 'id' | 'isDestroyed' | 'isCrashed' | 'getOSProcessId'>;
type WindowIdentity = Pick<BaseWindow, 'id'>;

type ProcessMetricEntry = {
  pid: number;
  type: string;
  name: string | undefined;
  serviceName: string | undefined;
  workingSetKb: number | undefined;
  peakWorkingSetKb: number | undefined;
  privateKb: number | undefined;
};

type RendererAttribution = {
  rendererOsPid: number;
  webContentsId: number;
  windowId: number | null;
  role: RendererRole;
};

export type MemoryMetricTotal = {
  totalKb: number | null;
  reportedProcesses: number;
  missingProcesses: number;
  complete: boolean;
};

export type ElectronMemoryBucket = {
  processCount: number;
  webContentsCount: number;
  workingSet: MemoryMetricTotal;
  privateMemory: MemoryMetricTotal;
};

export type SharedRendererPidEntry = {
  pid: number;
  roles: RendererRole[];
  webContentsCount: number;
};

export type CollectionStatus = 'ok' | 'partial' | 'failed';

export type StartupProcessMemorySample = {
  scope: 'electron-only';
  processes: ProcessMetricEntry[];
  rendererAttribution: RendererAttribution[];
  processList: {
    total: number;
    listed: number;
    truncated: boolean;
  };
  collection: {
    appMetrics: CollectionStatus;
    appMetricsErrorName?: string;
    webContents: CollectionStatus;
    webContentsErrorName?: string;
    failedWebContentsCount: number;
    duplicatePidRows: number;
    invalidMetricRows: number;
    unmatchedWebContentsCount: number;
  };
  electronTotals: ElectronMemoryBucket;
  byRole: Partial<Record<ElectronProcessRole, ElectronMemoryBucket>>;
  sharedRendererPids: SharedRendererPidEntry[];
};

// Auxiliary surfaces without an existing registry: weak keys and scalar values
// let Electron collect the contents and their windows normally.
const taggedSurfaces = new WeakMap<RendererContents, { windowId: number; role: TaggedRendererRole }>();

export function tagRendererSurface(
  window: Pick<BrowserWindow, 'id' | 'webContents'>,
  role: TaggedRendererRole,
  contents = window.webContents
): void {
  taggedSurfaces.set(contents, { windowId: window.id, role });
}

export type ProcessMemorySources<T extends RendererContents> = {
  getAppMetrics: App['getAppMetrics'];
  getAllWebContents(): T[];
  browserPageWindow(contents: T): WindowIdentity | null;
  ownerWindow(contents: T): WindowIdentity | null;
  connectionIdFor(webContentsId: number): string | undefined;
  localConnectionId: string;
};

function errorName(error: unknown): string {
  return error instanceof Error ? error.name : typeof error;
}

function finiteNonNegativeKb(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : undefined;
}

function processMetrics(getAppMetrics: App['getAppMetrics']) {
  try {
    return getAppMetrics()
      .slice(0, MAX_LISTED_ELECTRON_PROCESSES)
      .map((metric) => ({
        pid: metric.pid,
        type: metric.type,
        name: metric.name,
        serviceName: metric.serviceName,
        workingSetKb: metric.memory.workingSetSize,
        peakWorkingSetKb: metric.memory.peakWorkingSetSize,
        privateKb: metric.memory.privateBytes,
      }));
  } catch {
    return [];
  }
}

function collectRendererAttribution<T extends RendererContents>(
  sources: Omit<ProcessMemorySources<T>, 'getAppMetrics'>
): {
  rendererAttribution: RendererAttribution[];
  status: CollectionStatus;
  errorName?: string;
  failedCount: number;
} {
  const rendererAttribution: RendererAttribution[] = [];
  let failedCount = 0;
  let allContents: T[];
  try {
    allContents = sources.getAllWebContents();
  } catch (error) {
    return {
      rendererAttribution,
      status: 'failed',
      errorName: errorName(error),
      failedCount: 0,
    };
  }
  for (const contents of allContents) {
    try {
      if (contents.isDestroyed() || contents.isCrashed()) continue;
      const rendererOsPid = contents.getOSProcessId();
      if (rendererOsPid <= 0) continue;
      const webContentsId = contents.id;
      const tagged = taggedSurfaces.get(contents);
      if (tagged) {
        rendererAttribution.push({ rendererOsPid, webContentsId, ...tagged });
        continue;
      }
      // A Browser Use page keeps its own window identity even while its view is
      // adopted into the desktop shell for presentation.
      const pageWindow = sources.browserPageWindow(contents);
      const connectionId = sources.connectionIdFor(webContentsId);
      let role: RendererRole = 'server-shell';
      if (pageWindow) role = 'browser-page';
      else if (connectionId === undefined) role = 'unclassified';
      else if (connectionId === sources.localConnectionId) role = 'local-shell';
      const windowId = (pageWindow ?? sources.ownerWindow(contents))?.id ?? null;
      rendererAttribution.push({ rendererOsPid, webContentsId, windowId, role });
    } catch {
      // A contents can disappear during enumeration; keep the other rows.
      failedCount += 1;
    }
  }
  return {
    rendererAttribution,
    status: failedCount > 0 ? 'partial' : 'ok',
    failedCount,
  };
}

/** Memory of the app's own shell renderers only (browser pages and
 *  auxiliary surfaces excluded), with how many processes it summed. Private memory is null where the OS reports none. */
export function shellRendererMemory(sample: ReturnType<typeof sampleProcessMemory>): {
  workingSetKb: number;
  privateKb: number | null;
  processes: number;
} {
  const shellPids = new Set(
    sample.rendererAttribution
      .filter((row) => row.role === 'local-shell' || row.role === 'server-shell')
      .map((row) => row.rendererOsPid)
  );
  const shells = sample.processes.filter((metric) => shellPids.has(metric.pid));
  return {
    workingSetKb: shells.reduce((sum, metric) => sum + (metric.workingSetKb || 0), 0),
    privateKb: summarizeMetric(shells, (metric) => metric.privateKb).totalKb,
    processes: shells.length,
  };
}

export function sampleProcessMemory<T extends RendererContents>(sources: ProcessMemorySources<T>) {
  return {
    processes: processMetrics(sources.getAppMetrics),
    rendererAttribution: collectRendererAttribution(sources).rendererAttribution,
  };
}

function summarizeMetric(
  rows: readonly ProcessMetricEntry[],
  read: (row: ProcessMetricEntry) => number | undefined
): MemoryMetricTotal {
  let sum = 0;
  let reportedProcesses = 0;
  let missingProcesses = 0;
  for (const row of rows) {
    const value = read(row);
    if (value === undefined) {
      missingProcesses += 1;
    } else {
      sum += value;
      reportedProcesses += 1;
    }
  }
  return {
    totalKb: reportedProcesses > 0 ? sum : null,
    reportedProcesses,
    missingProcesses,
    complete: rows.length > 0 && missingProcesses === 0,
  };
}

function summarizeBucket(rows: readonly ProcessMetricEntry[], webContentsCount: number): ElectronMemoryBucket {
  return {
    processCount: rows.length,
    webContentsCount,
    workingSet: summarizeMetric(rows, (row) => row.workingSetKb),
    privateMemory: summarizeMetric(rows, (row) => row.privateKb),
  };
}

function collectAllElectronProcesses(getAppMetrics: App['getAppMetrics']): {
  status: CollectionStatus;
  errorName?: string;
  uniqueProcesses: ProcessMetricEntry[];
  duplicatePidRows: number;
  invalidMetricRows: number;
} {
  let raw: ReturnType<App['getAppMetrics']>;
  try {
    raw = getAppMetrics();
  } catch (error) {
    return {
      status: 'failed',
      errorName: errorName(error),
      uniqueProcesses: [],
      duplicatePidRows: 0,
      invalidMetricRows: 0,
    };
  }
  const byPid = new Map<number, ProcessMetricEntry>();
  let duplicatePidRows = 0;
  let invalidMetricRows = 0;
  for (const metric of raw) {
    const pid = metric?.pid;
    if (typeof pid !== 'number' || !Number.isInteger(pid) || pid <= 0) {
      invalidMetricRows += 1;
      continue;
    }
    const entry: ProcessMetricEntry = {
      pid,
      type: typeof metric.type === 'string' && metric.type ? metric.type : 'Unknown',
      name: typeof metric.name === 'string' ? metric.name : undefined,
      serviceName: typeof metric.serviceName === 'string' ? metric.serviceName : undefined,
      workingSetKb: finiteNonNegativeKb(metric.memory?.workingSetSize),
      peakWorkingSetKb: finiteNonNegativeKb(metric.memory?.peakWorkingSetSize),
      privateKb: finiteNonNegativeKb(metric.memory?.privateBytes),
    };
    const existing = byPid.get(pid);
    if (!existing) {
      byPid.set(pid, entry);
      continue;
    }
    duplicatePidRows += 1;
    if (existing.type === 'Unknown' && entry.type !== 'Unknown') existing.type = entry.type;
    if (existing.name === undefined && entry.name !== undefined) existing.name = entry.name;
    if (existing.serviceName === undefined && entry.serviceName !== undefined) existing.serviceName = entry.serviceName;
    if (existing.workingSetKb === undefined && entry.workingSetKb !== undefined) existing.workingSetKb = entry.workingSetKb;
    if (existing.peakWorkingSetKb === undefined && entry.peakWorkingSetKb !== undefined) {
      existing.peakWorkingSetKb = entry.peakWorkingSetKb;
    }
    if (existing.privateKb === undefined && entry.privateKb !== undefined) existing.privateKb = entry.privateKb;
  }
  return {
    status: 'ok',
    uniqueProcesses: [...byPid.values()],
    duplicatePidRows,
    invalidMetricRows,
  };
}

function classifyElectronRole(
  metric: ProcessMetricEntry,
  pidRoles: ReadonlyMap<number, ReadonlySet<RendererRole>>
): ElectronProcessRole {
  switch (metric.type) {
    case 'Browser':
      return 'main';
    case 'GPU':
      return 'gpu';
    case 'Utility':
      return 'utility';
    case 'Zygote':
      return 'zygote';
    case 'Sandbox helper':
      return 'sandbox-helper';
    case 'Pepper Plugin':
    case 'Pepper Plugin Broker':
      return 'plugin';
    case 'Tab': {
      const roles = pidRoles.get(metric.pid);
      if (!roles || roles.size === 0) return 'unattributed-renderer';
      if (roles.size === 1) {
        const [onlyRole] = roles;
        return onlyRole ?? 'unattributed-renderer';
      }
      return 'shared-renderer';
    }
    default:
      return 'other-electron';
  }
}

export function failedStartupProcessMemorySample(error: unknown): StartupProcessMemorySample {
  const name = errorName(error);
  return {
    scope: 'electron-only',
    processes: [],
    rendererAttribution: [],
    processList: { total: 0, listed: 0, truncated: false },
    collection: {
      appMetrics: 'failed',
      appMetricsErrorName: name,
      webContents: 'failed',
      webContentsErrorName: name,
      failedWebContentsCount: 0,
      duplicatePidRows: 0,
      invalidMetricRows: 0,
      unmatchedWebContentsCount: 0,
    },
    electronTotals: summarizeBucket([], 0),
    byRole: {},
    sharedRendererPids: [],
  };
}

/** Full Electron-only startup snapshot: aggregates all unique PIDs before capping the
 *  serialized process list, keeping working set and private counters separate and
 *  preserving per-process peaks without summing non-simultaneous peaks. */
export function sampleStartupProcessMemory<T extends RendererContents>(
  sources: ProcessMemorySources<T>
): StartupProcessMemorySample {
  const metrics = collectAllElectronProcesses(sources.getAppMetrics);
  const attribution = collectRendererAttribution(sources);
  const { rendererAttribution } = attribution;

  const pidRoles = new Map<number, Set<RendererRole>>();
  const pidWebContentsCounts = new Map<number, number>();
  for (const row of rendererAttribution) {
    let roles = pidRoles.get(row.rendererOsPid);
    if (!roles) {
      roles = new Set();
      pidRoles.set(row.rendererOsPid, roles);
    }
    roles.add(row.role);
    pidWebContentsCounts.set(row.rendererOsPid, (pidWebContentsCounts.get(row.rendererOsPid) ?? 0) + 1);
  }

  const knownPids = new Set<number>();
  const roleGroups = new Map<ElectronProcessRole, { rows: ProcessMetricEntry[]; webContentsCount: number }>();
  const sharedRendererPids: SharedRendererPidEntry[] = [];
  let matchedWebContentsCount = 0;

  for (const metric of metrics.uniqueProcesses) {
    knownPids.add(metric.pid);
    const role = classifyElectronRole(metric, pidRoles);
    const webContentsCount = metric.type === 'Tab' ? (pidWebContentsCounts.get(metric.pid) ?? 0) : 0;
    matchedWebContentsCount += webContentsCount;
    if (role === 'shared-renderer') {
      sharedRendererPids.push({
        pid: metric.pid,
        roles: [...(pidRoles.get(metric.pid) ?? [])].sort(),
        webContentsCount,
      });
    }
    let group = roleGroups.get(role);
    if (!group) {
      group = { rows: [], webContentsCount: 0 };
      roleGroups.set(role, group);
    }
    group.rows.push(metric);
    group.webContentsCount += webContentsCount;
  }

  let unmatchedWebContentsCount = 0;
  for (const row of rendererAttribution) {
    if (!knownPids.has(row.rendererOsPid)) unmatchedWebContentsCount += 1;
  }

  const electronTotals = summarizeBucket(metrics.uniqueProcesses, matchedWebContentsCount);
  const byRole: Partial<Record<ElectronProcessRole, ElectronMemoryBucket>> = {};
  for (const role of [...roleGroups.keys()].sort()) {
    const group = roleGroups.get(role);
    if (group) byRole[role] = summarizeBucket(group.rows, group.webContentsCount);
  }

  let appMetricsStatus = metrics.status;
  if (
    appMetricsStatus === 'ok' &&
    (metrics.invalidMetricRows > 0 ||
      electronTotals.workingSet.missingProcesses > 0 ||
      (electronTotals.privateMemory.reportedProcesses > 0 && electronTotals.privateMemory.missingProcesses > 0))
  ) {
    appMetricsStatus = 'partial';
  }

  const processes = metrics.uniqueProcesses.slice(0, MAX_LISTED_ELECTRON_PROCESSES);
  const total = metrics.uniqueProcesses.length;
  const listed = processes.length;

  return {
    scope: 'electron-only',
    processes,
    rendererAttribution,
    processList: {
      total,
      listed,
      truncated: total > listed,
    },
    collection: {
      appMetrics: appMetricsStatus,
      ...(metrics.errorName ? { appMetricsErrorName: metrics.errorName } : {}),
      webContents: attribution.status,
      ...(attribution.errorName ? { webContentsErrorName: attribution.errorName } : {}),
      failedWebContentsCount: attribution.failedCount,
      duplicatePidRows: metrics.duplicatePidRows,
      invalidMetricRows: metrics.invalidMetricRows,
      unmatchedWebContentsCount,
    },
    electronTotals,
    byRole,
    sharedRendererPids,
  };
}
