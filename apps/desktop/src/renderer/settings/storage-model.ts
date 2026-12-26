import type {
  StorageCleanFailure,
  StorageCleanPreview,
  StorageItem,
  StorageKind,
  StorageRefusal,
} from '../../../../../packages/protocol/src/index.ts';
import { t } from '../i18n';
import { formatByteSize } from '../worktree-branch-model';
import { relativeWhen } from './relative-when';

/** `storage/cleanStorage` takes no more ids in one run. */
export const MAX_CLEANED = 5000;

export function storageKindLabel(kind: StorageKind): string {
  switch (kind) {
    case 'worktrees':
      return t('Worktrees');
    case 'temporary':
      return t('Temporary files');
    case 'conversations':
      return t('Conversation history');
    case 'agentWork':
      return t('Agent work');
    case 'media':
      return t('Images and video');
    case 'attachments':
      return t('Attachments');
    case 'other':
      return t('Other');
  }
}

/** Kinds only the person picks, and is asked about once more. */
const LOST_KINDS: ReadonlySet<StorageKind> = new Set(['conversations', 'media', 'attachments']);
export const isLostKind = (kind: StorageKind): boolean => LOST_KINDS.has(kind);

export const storageSize = (bytes: number): string => formatByteSize(bytes).replace('.0 ', ' ') || '0 B';

export const bytesOf = (items: Iterable<StorageItem>): number => {
  let bytes = 0;
  for (const item of items) bytes += item.bytes;
  return bytes;
};

/** Why an item stays. */
export function refusalText(reason: StorageRefusal): string {
  switch (reason) {
    case 'running':
      return t('In use');
    case 'recent':
      return t('Just used');
    case 'needed':
      return t('Used by a conversation');
    case 'unread':
      return t('Unread report');
    case 'uncommitted':
      return t('Uncommitted');
    case 'unmerged':
      return t('Not merged');
    case 'changed':
      return t('Changed since');
    case 'locked':
      return t('Open in another program');
    case 'unknown':
      return t("Can't be checked now");
    case 'refused':
      return t('Refused');
    case 'kept':
      return t('Kept by the app');
  }
}

/** The quiet fact beside an item's name. */
export function itemNote({ kind, detail }: StorageItem): string {
  if (kind === 'worktrees') {
    if (detail.uncommitted) return t('Uncommitted');
    if (detail.merged !== undefined) return detail.merged ? t('Merged') : t('Not merged');
  }
  if (detail.setAside) return t('Set-aside files');
  if (kind === 'temporary' && detail.owner) {
    switch (detail.owner) {
      case 'conversation':
        return t('Conversation');
      case 'agent':
        return t('Agent');
      case 'bot':
        return t('Bot');
      case 'orphan':
        return t('Deleted conversation');
    }
  }
  if ((kind === 'media' || kind === 'attachments') && detail.conversations)
    return t('{{count}} conversations', { count: detail.conversations });
  return detail.lastUsedAt ? relativeWhen(detail.lastUsedAt) : '';
}

export const itemName = (item: Pick<StorageItem, 'name' | 'kind'>): string =>
  item.name || (item.kind === 'conversations' ? t('Untitled session') : storageKindLabel(item.kind));

/** The name in full, whose it is and where, for the pointer resting on a row. */
export function itemTitle(item: StorageItem): string {
  return [itemName(item), item.detail.ownerTitle, item.detail.projectPath].filter(Boolean).join('\n');
}

/** What goes before the person says otherwise: the disposable items, all that can go, or nothing. */
export type PickBase = 'safe' | 'all' | 'none';

/** The checked items: `base`, with the ones the person set by hand. `beyond`: those one run does not take. */
export function pickedItems(
  items: Iterable<StorageItem>,
  base: PickBase,
  chosen: ReadonlyMap<string, boolean>
): { picked: Map<string, StorageItem>; beyond: number } {
  const picked = new Map<string, StorageItem>();
  let beyond = 0;
  for (const item of items) {
    if (item.inUse || !(chosen.get(item.id) ?? (base === 'safe' ? item.safe : base === 'all'))) continue;
    if (picked.size < MAX_CLEANED) picked.set(item.id, item);
    else beyond += 1;
  }
  return { picked, beyond };
}

/** What is asked about once more before it goes. */
export interface Loss {
  readonly label: string;
  /** It does not come back. The commits of a deleted worktree stay in git, an attached file in its conversations. */
  readonly gone: boolean;
  /** Its conversations no longer show it. */
  readonly shown?: boolean;
  /** Its owner deletes it only when told to all the same. */
  readonly force: boolean;
}

const uncommitted = (): Loss => ({ label: t('Uncommitted'), gone: true, force: true });
const unmerged = (): Loss => ({ label: t('Not merged'), gone: false, force: true });

export function lossOfItem({ kind, detail }: StorageItem): Loss | null {
  if (isLostKind(kind))
    return { label: storageKindLabel(kind), gone: kind !== 'attachments', shown: kind === 'media', force: false };
  if (kind !== 'worktrees') return null;
  if (detail.uncommitted) return uncommitted();
  return detail.merged === false ? unmerged() : null;
}

/** Of an item that stayed: the choice itself was asked about when it was made. */
export function lossOfFailure({ reason }: StorageCleanFailure): Loss | null {
  if (reason === 'uncommitted') return uncommitted();
  return reason === 'unmerged' ? unmerged() : null;
}

/** The second question, over what the core says the choice comes to. */
export function lossQuestion(losses: readonly Loss[], { count, bytes, conversations }: StorageCleanPreview): string {
  const totals = (gone: boolean) => {
    const byLabel = new Map<string, number>();
    for (const loss of losses) if (loss.gone === gone) byLabel.set(loss.label, (byLabel.get(loss.label) ?? 0) + 1);
    return [...byLabel].map(([kind, total]) => t('{{kind}}: {{total}}', { kind, total }));
  };
  const gone = totals(true);
  return [
    t('Delete {{count}} items · {{size}}', { count, size: storageSize(bytes) }),
    ...totals(false),
    ...(gone.length ? [t("Items that can't be restored"), ...gone] : []),
    ...(conversations && losses.some(({ shown }) => shown)
      ? [t('No longer shown in {{count}} conversations', { count: conversations })]
      : []),
  ].join('\n');
}
