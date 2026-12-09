import type { BrowserSnapshotElement, BrowserSnapshotPayload } from './accessibility';

interface BrowserRefFingerprint {
  ref: string;
  snapshotId: string;
  url: string;
  role: string;
  name: string;
  href: string;
  /** Value and states are remembered for change reports, not for recovery. */
  value?: string;
  states?: string[];
  /** The snapshot marked it a secret field (a password / protected input). */
  sensitive?: boolean;
}

export interface BrowserRefSet {
  snapshotId: string;
  revision?: string;
  url: string;
  viewportWidth: number;
  viewportHeight: number;
  refs: Map<string, BrowserRefFingerprint>;
  /** How much of the page this observation actually reported. A capped or
   *  filtered snapshot is not the whole page, so a later comparison against it
   *  has to say that what it never covered is unseen, not newly arrived. */
  coveredElements?: number;
  totalElements?: number;
  query?: string;
}

interface BrowserRefRecoveryResult {
  ref?: string;
  reason?: string;
}

function pageId(snapshotId: string): string {
  return snapshotId.replace(/-s\d+$/i, '');
}

function fingerprint(payload: BrowserSnapshotPayload, element: BrowserSnapshotElement): BrowserRefFingerprint {
  return {
    ref: element.ref,
    snapshotId: payload.snapshotId,
    url: payload.url,
    role: element.role,
    name: element.name,
    href: element.href || '',
    // A secret is never kept, but filling one is still a change to report.
    value: element.value || (element.filled ? '[REDACTED]' : ''),
    states: element.states || [],
    ...(element.sensitive ? { sensitive: true } : {}),
  };
}

/** A key that treats two elements as the same thing in the same state. */
export function browserRefStateKey(entry: {
  role: string;
  name: string;
  href?: string;
  value?: string;
  states?: string[];
}): string {
  return JSON.stringify([
    entry.role,
    entry.name,
    entry.href || '',
    entry.value || '',
    [...(entry.states || [])].sort(),
  ]);
}

export function createBrowserRefSet(payload: BrowserSnapshotPayload): BrowserRefSet {
  return {
    snapshotId: payload.snapshotId,
    url: payload.url,
    viewportWidth: payload.viewportWidth,
    viewportHeight: payload.viewportHeight,
    refs: new Map(payload.elements.map((element) => [element.ref, fingerprint(payload, element)])),
    coveredElements: payload.elements.length,
    totalElements: payload.totalElements,
    ...(payload.query ? { query: payload.query } : {}),
  };
}

export function recoverBrowserRef(
  source: BrowserRefFingerprint,
  fresh: BrowserRefSet,
  origin?: BrowserRefSet
): BrowserRefRecoveryResult {
  if (source.url !== fresh.url || pageId(source.snapshotId) !== pageId(fresh.snapshotId)) {
    return { reason: 'the page or URL changed' };
  }
  if (!source.name && !source.href) {
    return { reason: 'the original element has no stable semantic name or link target' };
  }
  const sameIdentity = (candidate: BrowserRefFingerprint) =>
    candidate.role === source.role && candidate.name === source.name && candidate.href === source.href;
  if (origin) {
    const sourceMatches = [...origin.refs.values()].filter(sameIdentity);
    if (sourceMatches.length > 1) {
      return {
        reason: `${sourceMatches.length} elements in the original snapshot share that semantic identity, making recovery ambiguous`,
      };
    }
  }
  const matches = [...fresh.refs.values()].filter(sameIdentity);
  if (matches.length === 1) return { ref: matches[0].ref };
  if (matches.length === 0) return { reason: 'no exact semantic match exists in the fresh snapshot' };
  return { reason: `${matches.length} exact semantic matches are ambiguous` };
}

export function isBrowserStaleRefError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /\b(?:stale|detached)\b|no node with given id|could not find node|node[^\n]*not found|cannot find context with specified id/i.test(
    message
  );
}
