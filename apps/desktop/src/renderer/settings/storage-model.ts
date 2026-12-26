import type {
  StorageItem,
  StorageKind,
  StorageLoss,
  StorageRefusal,
} from '../../../../../packages/protocol/src/index.ts';
import { t } from '../i18n';
import { formatByteSize } from '../worktree-branch-model';
import { relativeWhen } from './relative-when';

/** `storage/cleanStorage` takes no more ids in one run. */
export const MAX_CLEANED = 5000;
/** `storage/listStorageItems` gives no more rows at a time. */
export const MAX_PAGE = 500;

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

/** The checked items that can go. `beyond`: those one run does not take. */
export function pickedItems(
  items: Iterable<StorageItem>,
  isChecked: (item: StorageItem) => boolean
): { picked: Map<string, StorageItem>; beyond: number } {
  const picked = new Map<string, StorageItem>();
  let beyond = 0;
  for (const item of items) {
    if (item.inUse || !isChecked(item)) continue;
    if (picked.size < MAX_CLEANED) picked.set(item.id, item);
    else beyond += 1;
  }
  return { picked, beyond };
}

/** What a worktree alone holds, as its row has it: it goes only once this was told and agreed to. */
export function ownWork({ id, detail: { uncommitted, unmerged } }: StorageItem): StorageLoss | null {
  if (!uncommitted && !unmerged) return null;
  return { id, ...(uncommitted ? { uncommitted } : {}), ...(unmerged ? { unmerged } : {}) };
}

/** The second question, before `items` go; empty when nothing of them is missed. `conversations`: how many show a picture or
 *  video of them. */
export function lossQuestion(items: readonly StorageItem[], conversations = 0): string {
  const kinds = new Map<StorageKind, number>();
  let [uncommitted, unmerged] = [0, 0];
  for (const item of items) {
    if (isLostKind(item.kind)) kinds.set(item.kind, (kinds.get(item.kind) ?? 0) + 1);
    const own = ownWork(item);
    uncommitted += own?.uncommitted ?? 0;
    unmerged += own?.unmerged ?? 0;
  }
  const attached = kinds.get('attachments') ?? 0;
  kinds.delete('attachments');
  const total = (kind: string, count: number) => t('{{kind}}: {{total}}', { kind, total: count });
  // The commits of a deleted worktree stay in git, an attached file in its conversations.
  const back = [
    ...(attached ? [total(storageKindLabel('attachments'), attached)] : []),
    ...(unmerged ? [t('{{count}} unmerged commits', { count: unmerged })] : []),
  ];
  const gone = [
    ...[...kinds].map(([kind, count]) => total(storageKindLabel(kind), count)),
    ...(uncommitted ? [total(t('Uncommitted files'), uncommitted)] : []),
  ];
  if (!back.length && !gone.length) return '';
  return [
    t('Delete {{count}} items · {{size}}', { count: items.length, size: storageSize(bytesOf(items)) }),
    ...back,
    ...(gone.length ? [t("Items that can't be restored"), ...gone] : []),
    ...(conversations ? [t('No longer shown in {{count}} conversations', { count: conversations })] : []),
  ].join('\n');
}
