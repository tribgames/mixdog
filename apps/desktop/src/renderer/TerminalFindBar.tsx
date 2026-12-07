import { ChevronDown, ChevronUp, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { t } from './i18n';

interface TerminalFindOptions {
  caseSensitive: boolean;
  regex: boolean;
}

/** One terminal's search: `step` 0 searches again from the current match (typing, a toggle), 1/-1 moves. */
export interface TerminalSearch {
  find(query: string, options: TerminalFindOptions, step: 0 | 1 | -1): void;
  clear(): void;
  /** `index` is -1 when there are more matches than are counted. */
  onResults(listener: (results: { index: number; count: number }) => void): () => void;
}

/** What the count slot says: nothing for an empty query, "No results" in red. */
function terminalFindCount(query: string, index: number, count: number): { text: string; none: boolean } {
  if (!query) return { text: '', none: false };
  if (count <= 0) return { text: t('No results'), none: true };
  if (index < 0) return { text: `${count.toLocaleString()}+`, none: false };
  return { text: t('{{current}} of {{total}}', { current: index + 1, total: count }), none: false };
}

/** Whether a key opens the find bar: Cmd+F on macOS, where Ctrl+F stays the shell's cursor-forward; Ctrl+F elsewhere. */
export function isTerminalFindChord(
  event: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'isComposing'>,
  isMac: boolean
): boolean {
  if (event.key.toLowerCase() !== 'f' || event.shiftKey || event.altKey || event.isComposing) return false;
  return isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
}

/** Ctrl+F over the terminal: count, case, regex, previous/next, Esc to close. */
export function TerminalFindBar({
  search,
  focusNonce,
  onClose,
}: {
  search: TerminalSearch;
  /** Changes on each Ctrl+F: the field takes focus with its text selected. */
  focusNonce: number;
  onClose(): void;
}) {
  const input = useRef<HTMLInputElement | null>(null);
  const [query, setQuery] = useState('');
  const [options, setOptions] = useState<TerminalFindOptions>({ caseSensitive: false, regex: false });
  const [results, setResults] = useState({ index: -1, count: 0 });
  useEffect(() => search.onResults(setResults), [search]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each Ctrl+F (a new nonce) refocuses the field.
  useLayoutEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, [focusNonce]);
  const run = (nextQuery: string, nextOptions: TerminalFindOptions, step: 0 | 1 | -1) => {
    if (!nextQuery) {
      search.clear();
      setResults({ index: -1, count: 0 });
      return;
    }
    search.find(nextQuery, nextOptions, step);
  };
  const toggle = (key: keyof TerminalFindOptions) => {
    const next = { ...options, [key]: !options[key] };
    setOptions(next);
    run(query, next, 0);
  };
  const count = terminalFindCount(query, results.index, results.count);
  const noMatches = !query || results.count <= 0;
  const close = () => {
    search.clear();
    onClose();
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: a div keeps the overlay's flex row the stylesheet lays out
    <div className={`terminal-find${count.none ? ' is-none' : ''}`} role="search" aria-label={t('Find')}>
      <input
        ref={input}
        className="terminal-find-input"
        type="text"
        placeholder={t('Find')}
        aria-label={t('Find')}
        spellCheck={false}
        value={query}
        onChange={(event) => {
          setQuery(event.currentTarget.value);
          run(event.currentTarget.value, options, 0);
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Enter') {
            event.preventDefault();
            if (query) run(query, options, event.shiftKey ? -1 : 1);
          } else if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            close();
          }
        }}
      />
      <span className="terminal-find-count" aria-live="polite">
        {count.text}
      </span>
      <button
        type="button"
        className="terminal-find-button terminal-find-toggle"
        aria-pressed={options.caseSensitive}
        aria-label={t('Match case')}
        data-tooltip={t('Match case')}
        onClick={() => toggle('caseSensitive')}
      >
        Aa
      </button>
      <button
        type="button"
        className="terminal-find-button terminal-find-toggle"
        aria-pressed={options.regex}
        aria-label={t('Use regular expression')}
        data-tooltip={t('Use regular expression')}
        onClick={() => toggle('regex')}
      >
        .*
      </button>
      <span className="terminal-find-separator" aria-hidden="true" />
      <button
        type="button"
        className="terminal-find-button"
        aria-label={t('Previous match')}
        data-tooltip={t('Previous match')}
        disabled={noMatches}
        onClick={() => run(query, options, -1)}
      >
        <ChevronUp size={15} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="terminal-find-button"
        aria-label={t('Next match')}
        data-tooltip={t('Next match')}
        disabled={noMatches}
        onClick={() => run(query, options, 1)}
      >
        <ChevronDown size={15} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="terminal-find-button"
        aria-label={t('Close')}
        data-tooltip={t('Close')}
        onClick={close}
      >
        <X size={15} aria-hidden="true" />
      </button>
    </div>
  );
}
