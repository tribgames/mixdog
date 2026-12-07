import { useMemo, useRef } from 'react';
import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
import type { TranscriptItem } from './desktop-types';
import { isUndoTarget } from './message-undo';

/** Esc-Esc message selector source where the stored history cannot be listed: the most recent prompts held that undo
 *  reaches, by their history position (what the undo preview takes), oldest → newest (TUI parity, capped like the
 *  terminal picker). */
export function useComposerUserMessages(settledItems: readonly TranscriptItem[]) {
  const shown = useRef<Array<{ id: string; text: string }>>([]);
  return useMemo(() => {
    const rows: Array<{ id: string; text: string }> = [];
    for (let index = settledItems.length - 1; index >= 0 && rows.length < 20; index -= 1) {
      const item = settledItems[index];
      if (!item || !isUndoTarget(item)) continue;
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
