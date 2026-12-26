import type { StorageItem, StorageKind, StorageRefusal } from '../../../../../packages/protocol/src/index.ts';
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

/** Kinds of which nothing comes back once deleted. The app never picks one by itself. */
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
      return t('Required');
  }
}

/** The quiet fact beside an item's name. */
export function itemNote({ kind, detail }: StorageItem): string {
  if (kind === 'worktrees' && detail.merged) return t('Merged');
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

/** The checked items: `base`, with the ones the person set by hand. */
export function pickedItems(
  items: Iterable<StorageItem>,
  base: PickBase,
  chosen: ReadonlyMap<string, boolean>
): Map<string, StorageItem> {
  const picked = new Map<string, StorageItem>();
  for (const item of items) {
    if (picked.size === MAX_CLEANED) break;
    if (item.inUse) continue;
    if (chosen.get(item.id) ?? (base === 'safe' ? item.safe : base === 'all')) picked.set(item.id, item);
  }
  return picked;
}

/** The second question over checked items that do not come back; null when all of them can go at once. */
export function lossQuestion(picked: ReadonlyMap<string, StorageItem>): string | null {
  const counts = new Map<StorageKind, number>();
  const shown: number[] = [];
  for (const { kind, detail } of picked.values()) {
    if (!isLostKind(kind)) continue;
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
    if (detail.conversations) shown.push(detail.conversations);
  }
  if (!counts.size) return null;
  const lines = [
    t('Delete {{count}} items · {{size}}', { count: picked.size, size: storageSize(bytesOf(picked.values())) }),
    t("Items that can't be restored"),
    ...[...counts].map(([kind, total]) => t('{{kind}}: {{total}}', { kind: storageKindLabel(kind), total })),
  ];
  // Several items may be shown in the same conversation: only a single one's number is the number of conversations.
  if (shown.length === 1) lines.push(t('No longer shown in {{count}} conversations', { count: shown[0] }));
  else if (shown.length > 1) lines.push(t('{{count}} items shown in conversations', { count: shown.length }));
  return lines.join('\n');
}
