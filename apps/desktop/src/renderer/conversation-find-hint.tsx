import { createContext, useContext } from 'react';
import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';

/** The query of the conversation's open find bar; '' while it is closed. */
export const ConversationFindQueryContext = createContext('');

/** Lower case that keeps every offset: a unit whose lower case is longer stays as it is. */
export function foldCase(text: string): string {
  const lowered = text.toLowerCase();
  if (lowered.length === text.length) return lowered;
  let out = '';
  for (const unit of text) {
    const low = unit.toLowerCase();
    out += low.length === unit.length ? low : unit;
  }
  return out;
}

let toolTexts = new WeakMap<object, string>();

export function clearToolFindText(): void {
  toolTexts = new WeakMap();
}

function collectStrings(value: unknown, out: string[], depth: number): void {
  if (typeof value === 'string') out.push(value);
  else if (depth < 3 && value && typeof value === 'object') {
    for (const entry of Object.values(value)) collectStrings(entry, out, depth + 1);
  }
}

/** What a folded tool round holds in memory: its calls' arguments and outputs as received, and the thoughts among them. */
export function toolItemsFindText(items: readonly TranscriptItem[]): string {
  return items
    .map((item) => {
      let text = toolTexts.get(item);
      if (text === undefined) {
        const parts: string[] = [];
        if (item.kind === 'thought') parts.push(String(item.text ?? ''));
        collectStrings(item.args, parts, 0);
        if (typeof item.result === 'string') parts.push(item.result);
        if (typeof item.rawResult === 'string' && item.rawResult !== item.result) parts.push(item.rawResult);
        text = foldCase(parts.join('\n'));
        toolTexts.set(item, text);
      }
      return text;
    })
    .join('\n');
}

/** A folded part of a row holds a match of the open find bar: the row says so instead of opening. */
export function FoldedFindHint({
  folded,
  text,
  onOpen,
}: {
  folded: boolean;
  /** The folded text, read only while a query is open. */
  text: () => string;
  /** Opens the folded part in place; absent where the hint sits inside the row's own toggle. */
  onOpen?: () => void;
}) {
  const query = useContext(ConversationFindQueryContext);
  if (!folded || !query || !foldCase(text()).includes(foldCase(query))) return null;
  const label = t('Match in folded content');
  if (!onOpen) return <span className="conversation-find-fold-hint">{label}</span>;
  return (
    <button type="button" className="conversation-find-fold-hint" onClick={onOpen}>
      {label}
    </button>
  );
}
