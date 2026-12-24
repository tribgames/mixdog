// A transcript message's "More actions" menu: what it offers beyond the buttons beside it.
import type { ComponentProps } from 'react';
import { showDesktopToast, showErrorToast } from './desktop-toasts';
import { t } from './i18n';
import { markdownPlainText } from './markdown-plain-text';
import { useMessageUndo } from './message-undo';
import { useReplyQuotesFull } from './reply-quotes';
import { RowOverflowMenu } from './RowOverflowMenu';
import { copyTextToClipboard } from './text-format';

type MenuItems = ComponentProps<typeof RowOverflowMenu>['items'];

function MessageMoreMenu({ items }: { items: MenuItems }) {
  return (
    <RowOverflowMenu label={t('More actions')} tooltip={t('More actions')} className="message-actions" items={items} />
  );
}

const forkItem = (onFork: () => void) => ({ id: 'fork', label: t('Fork from here'), onSelect: onFork });

export function PromptMoreMenu({ onFork }: { onFork(): void }) {
  return <MessageMoreMenu items={[forkItem(onFork)]} />;
}

function copyWithoutFormatting(text: string): void {
  void markdownPlainText(text)
    .then(copyTextToClipboard)
    .then(
      () => showDesktopToast(t('Copied'), 'success'),
      (error: unknown) => showErrorToast(t('Copy failed'), error)
    );
}

/** `text`: what the reply's Copy response writes. `forkPosition`: where a fork holding the reply's turn ends. */
export function ReplyMoreMenu({ text, forkPosition }: { text: string; forkPosition?: string }) {
  const session = useMessageUndo();
  const quotesFull = useReplyQuotesFull(session?.sessionId);
  const fork = session?.fork;
  const quote = session?.quote;
  const items: MenuItems = [];
  if (fork && forkPosition) items.push(forkItem(() => fork({ throughPosition: forkPosition })));
  if (text) {
    if (quote) {
      items.push({ id: 'quote', label: t('Action: Quote'), disabled: quotesFull, onSelect: () => quote(text) });
    }
    items.push({
      id: 'copy-plain',
      label: t('Copy without formatting'),
      onSelect: () => copyWithoutFormatting(text),
    });
  }
  return items.length ? <MessageMoreMenu items={items} /> : null;
}
