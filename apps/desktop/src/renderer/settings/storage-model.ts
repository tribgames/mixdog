import type {
  StorageCleanPreview,
  StorageItem,
  StorageKind,
  StorageLoss,
  StorageRefusal,
} from '../../../../../packages/protocol/src/index.ts';
import { t } from '../i18n';
import { formatByteSize } from '../text-format';
import { relativeWhen } from './relative-when';

/** `storage/cleanStorage` takes no more ids in one run. */
const MAX_CLEANED = 5000;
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

/** What stands for a conversation without a title, by whose it is. */
function untitledConversation(owner: StorageItem['detail']['owner']): string {
  switch (owner) {
    case 'agent':
      return t('Agent');
    case 'bot':
      return t('Bot');
    case 'orphan':
      return t('Deleted conversation');
    case 'unwritten':
      return t('Conversations without your messages');
    default:
      return t('Untitled session');
  }
}

export const itemName = (item: Pick<StorageItem, 'name' | 'kind'> & Partial<Pick<StorageItem, 'detail'>>): string =>
  item.name || (item.kind === 'conversations' ? untitledConversation(item.detail?.owner) : storageKindLabel(item.kind));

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

/** Something in a worktree is nowhere else: only the core, looking now, tells what goes with it. */
export const holdsWork = ({ detail: { uncommitted, unmerged } }: StorageItem): boolean =>
  Boolean(uncommitted || unmerged);

/** Worktrees the question names; the rest it only counts. */
const NAMED = 5;

/** The second question, before `items` go; empty when nothing of them is missed. `shown`: what the core tells of them. */
export function lossQuestion(items: readonly StorageItem[], shown?: StorageCleanPreview): string {
  const kinds = new Map<StorageKind, number>();
  for (const { kind } of items) if (isLostKind(kind)) kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
  // The core counts conversations only where it can tell of all of them.
  const untold = kinds.has('media') && shown?.conversations == null;
  const conversations = kinds.has('media') ? (shown?.conversations ?? 0) : 0;
  const attached = kinds.get('attachments') ?? 0;
  kinds.delete('attachments');
  const total = (kind: string, count: number) => t('{{kind}}: {{total}}', { kind, total: count });
  const andMore = (n: number) => t('Storage: and {{n}} more', { n });
  const lostFiles = ({ uncommitted = 0, copies = [], files = [] }: StorageLoss) => {
    const names = [...copies, ...files];
    // A core that names none tells their number alone.
    if (!names.length) return total(t('Uncommitted files'), uncommitted);
    return names.join(', ') + (uncommitted > names.length ? ` ${andMore(uncommitted - names.length)}` : '');
  };
  const losses = new Map(shown?.losses?.map((loss) => [loss.id, loss]));
  let unmerged = 0;
  const trees: string[] = [];
  for (const item of items) {
    const loss = losses.get(item.id);
    unmerged += loss?.unmerged ?? 0;
    if (loss?.uncommitted) trees.push(`${itemName(item)} · ${lostFiles(loss)}`);
  }
  // The commits of a deleted worktree stay in git, an attached file in its conversations.
  const back = [
    ...(attached ? [total(storageKindLabel('attachments'), attached)] : []),
    ...(unmerged ? [t('{{count}} unmerged commits', { count: unmerged })] : []),
  ];
  const gone = [
    ...[...kinds].map(([kind, count]) => total(storageKindLabel(kind), count)),
    ...trees.slice(0, NAMED),
    ...(trees.length > NAMED ? [andMore(trees.length - NAMED)] : []),
  ];
  if (!back.length && !gone.length) return '';
  return [
    t('Delete {{count}} items · {{size}}', { count: items.length, size: storageSize(bytesOf(items)) }),
    ...back,
    ...(gone.length ? [t("Items that can't be restored"), ...gone] : []),
    ...(conversations ? [t('No longer shown in {{count}} conversations', { count: conversations })] : []),
    ...(untold ? [t("Couldn't check which conversations use them.")] : []),
  ].join('\n');
}
