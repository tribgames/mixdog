import { useMemo, useRef } from 'react';
import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
import type { TranscriptItem } from './desktop-types';
import { carriedState } from './list-carry';
import { isTurnPromptItem } from './message-undo';

/** The prompts among the rows, with their places. Whether one is stored is read as it is asked: a prompt sent gets its
 *  history position while its row stays as drawn (protocol-client `heldInPlace`). */
const promptsOf = carriedState<TranscriptItem, { at: number; item: TranscriptItem }[]>({
  make: () => [],
  rewind(prompts, from) {
    while ((prompts.at(-1)?.at ?? -1) >= from) prompts.pop();
  },
  read(prompts, items, from) {
    for (let at = from; at < items.length; at += 1) {
      const item = items[at];
      if (item && isTurnPromptItem(item)) prompts.push({ at, item });
    }
  },
});

/** Esc-Esc message selector source where the stored history cannot be listed: the most recent prompts held that undo
 *  reaches, by their history position (what the undo preview takes), oldest → newest (TUI parity, capped like the
 *  terminal picker). */
export function useComposerUserMessages(settledItems: readonly TranscriptItem[]) {
  const shown = useRef<Array<{ id: string; text: string }>>([]);
  return useMemo(() => {
    const rows: Array<{ id: string; text: string }> = [];
    const held = promptsOf(settledItems);
    for (let index = held.length - 1; index >= 0 && rows.length < 20; index -= 1) {
      const { item } = held[index] as { item: TranscriptItem };
      const text = String(item.text || '').trim();
      const position = historyPositionOf(item);
      if (!text || !position) continue;
      rows.push({ id: position, text });
    }
    rows.reverse();
    // A running turn settles items that are no prompts: the composer keeps the list it has while the prompts are the same.
    const previous = shown.current;
    if (
      rows.length === previous.length &&
      rows.every((row, i) => row.id === previous[i].id && row.text === previous[i].text)
    )
      return previous;
    shown.current = rows;
    return rows;
  }, [settledItems]);
}
