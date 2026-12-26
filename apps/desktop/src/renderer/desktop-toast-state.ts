import type { Toast, ToastAction as ToastButton } from './desktop-types';
// @ts-expect-error Shared runtime module is plain ESM.
import { describeError, safeErrorDetails } from '../../../../packages/protocol-client/src/rows/error-presentation.mjs';

/** How long a toast that is not an error stays up (and so how long its action can be taken). */
export const TOAST_LIFETIME_MS = 5000;

type ToastRecord = {
  id: string;
  group: string;
  tone: string;
  text: string;
  details: string[];
  rawDetails: string[];
  detailCount: number;
  hasDetail: boolean;
  /** `text` is the caller's fixed headline; `details` hold the raw errors. */
  headline: boolean;
  action?: ToastButton;
  count: number;
  source: 'host' | 'renderer';
  stateful: boolean;
  standing: boolean;
  onDismiss?: () => void;
  dismissed: boolean;
};
type ToastGroup = {
  key: string;
  tone: string;
  text: string;
  details: string[];
  rawDetails: string[];
  detailCount: number;
  hasDetail: boolean;
  headline: boolean;
  action?: ToastButton;
  count: number;
  ids: string[];
  onDismiss?: () => void;
};
type ToastAction =
  | { type: 'host'; toasts: readonly Toast[] }
  | { type: 'receive'; toast: Toast }
  | { type: 'dismiss'; ids: readonly string[] };

function recordOf(toast: Toast, source: ToastRecord['source']): ToastRecord | null {
  if (toast.owner === 'transcript') return null;
  const text = safeErrorDetails(toast.text || toast.message || '');
  if (!text) return null;
  const tone = String(toast.tone || 'info').toLowerCase();
  const details = safeErrorDetails(toast.details || toast.detail || '');
  const hasDetail = Boolean(details) && details !== text;
  const identity = tone === 'error' && !details ? describeError(text).fingerprint : text;
  return {
    id: `${source}:${String(toast.id ?? `${tone}:${text}`)}`,
    group: `${tone}:${String(toast.scope || '')}:${String(toast.groupKey || identity)}`,
    tone,
    text,
    details: [details || text],
    rawDetails: hasDetail ? [details] : [],
    detailCount: hasDetail ? 1 : 0,
    hasDetail,
    headline: Boolean(details) || toast.headline === true,
    ...(toast.action ? { action: toast.action } : {}),
    count: 1,
    source,
    stateful: toast.lifetime === 'state',
    standing: toast.standing === true,
    ...(toast.onDismiss ? { onDismiss: toast.onDismiss } : {}),
    dismissed: false,
  };
}

function receive(records: readonly ToastRecord[], next: ToastRecord): ToastRecord[] {
  const previous = records.find((record) => record.id === next.id);
  if (previous?.text === next.text && previous.group === next.group && previous.stateful === next.stateful)
    return records as ToastRecord[];
  const sameGroup = previous && previous.group === next.group;
  return [
    ...records.filter((record) => record.id !== next.id),
    {
      ...next,
      count: sameGroup ? previous.count + 1 : 1,
      hasDetail: (sameGroup ? previous.hasDetail : false) || next.hasDetail,
      details: sameGroup ? [...previous.details, ...next.details].slice(-20) : next.details,
      rawDetails: sameGroup ? [...previous.rawDetails, ...next.rawDetails].slice(-20) : next.rawDetails,
      detailCount: (sameGroup ? previous.detailCount : 0) + next.detailCount,
    },
  ].slice(-80);
}

export function reduceToasts(records: readonly ToastRecord[], action: ToastAction): ToastRecord[] {
  if (action.type === 'dismiss') {
    const ids = new Set(action.ids);
    return records.map((record) => (ids.has(record.id) ? { ...record, dismissed: true } : record));
  }
  if (action.type === 'receive') {
    const next = recordOf(action.toast, 'renderer');
    return next ? receive(records, next) : (records as ToastRecord[]);
  }
  const incoming = action.toasts
    .map((toast) => recordOf(toast, 'host'))
    .filter((record): record is ToastRecord => Boolean(record));
  const activeIds = new Set(incoming.map((record) => record.id));
  let next = records.filter((record) => record.source !== 'host' || !record.stateful || activeIds.has(record.id));
  for (const record of incoming) next = receive(next, record);
  return next;
}

export function groupToasts(records: readonly ToastRecord[]): ToastGroup[] {
  const groups = new Map<string, ToastGroup>();
  for (const record of records) {
    if (record.dismissed) continue;
    const previous = groups.get(record.group);
    groups.delete(record.group);
    groups.set(record.group, {
      key: record.group,
      tone: record.tone,
      text: record.text,
      hasDetail: previous?.hasDetail || record.hasDetail,
      headline: record.headline,
      ...(record.action ? { action: record.action } : {}),
      ...(record.onDismiss ? { onDismiss: record.onDismiss } : {}),
      count: (previous?.count || 0) + record.count,
      details: [...(previous?.details || []), ...record.details].slice(-20),
      rawDetails: [...(previous?.rawDetails || []), ...record.rawDetails].slice(-20),
      detailCount: (previous?.detailCount || 0) + record.detailCount,
      ids: [...(previous?.ids || []), record.id],
    });
  }
  return [...groups.values()].slice(-5);
}
